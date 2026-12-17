use super::super::capture::parse_layer;
use super::{
    RuntimeLayer, SettingsError, SourceDirectory, SourceTarget, UserConfigManager, admit, encode,
    invalid_hook_source, reread, revision,
};
use crate::local_runtime::{
    plugin_management::directory::source_io, session_runtime_manager::LocalExecutionEndpoint,
};
use crate::runtime::hooks::{HookAction, HookFileDocument, HookRule, WorkspaceHookGrant};
use std::path::{Path, PathBuf};

fn read_bytes(
    target: &SourceTarget,
    endpoint: Option<&LocalExecutionEndpoint>,
    path: &Path,
) -> Result<Option<Vec<u8>>, SettingsError> {
    if let Some(endpoint) = endpoint {
        let relative = path
            .strip_prefix(endpoint.workspace())
            .map_err(|_| SettingsError::Invalid)?;
        return Ok(endpoint
            .workspace_document(relative)
            .map_err(source_io)?
            .document
            .map(|(bytes, _)| bytes));
    }
    reread(&admit(path, target)?, target)
}

fn conflict(target: &SourceTarget, expected: &str, actual: String) -> SettingsError {
    SettingsError::Conflict {
        scope: target.scope(),
        expected: expected.into(),
        actual,
    }
}

impl UserConfigManager {
    fn publish_hook(
        &self,
        target: &SourceTarget,
        endpoint: Option<&LocalExecutionEndpoint>,
        path: &Path,
        expected: &str,
        edit: impl FnOnce(Option<&[u8]>) -> Result<Option<Vec<u8>>, SettingsError>,
    ) -> Result<String, SettingsError> {
        let prepare = |bytes: Option<&[u8]>| {
            let actual = revision(bytes);
            if actual != expected {
                return Err(conflict(target, expected, actual));
            }
            let candidate = edit(bytes)?;
            if candidate
                .as_ref()
                .is_some_and(|bytes| bytes.len() as u64 > rustx_bounded_file::MAX_RESOURCE_BYTES)
            {
                return Err(SettingsError::Invalid);
            }
            Ok(candidate)
        };
        if let Some(endpoint) = endpoint {
            let relative = path
                .strip_prefix(endpoint.workspace())
                .map_err(|_| SettingsError::Invalid)?;
            let snapshot = endpoint.workspace_document(relative).map_err(source_io)?;
            let original = snapshot.document.as_ref();
            let candidate = prepare(original.map(|(bytes, _)| bytes.as_slice()))?;
            let stamp = original.map(|(_, stamp)| stamp.revision.as_str());
            let result = match (candidate.as_deref(), stamp) {
                (Some(bytes), _) => endpoint
                    .write_workspace_document(path, bytes, stamp)
                    .map(|_| ()),
                (None, Some(stamp)) => endpoint.remove_workspace_document(path, stamp),
                (None, None) => Ok(()),
            };
            if let Err(error) = result {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    let observed = read_bytes(target, Some(endpoint), path)?;
                    return Err(conflict(target, expected, revision(observed.as_deref())));
                }
                return Err(source_io(error));
            }
            return Ok(revision(candidate.as_deref()));
        }
        let source = SourceDirectory::create(path).map_err(SettingsError::Io)?;
        let name = path.file_name().ok_or(SettingsError::Invalid)?;
        let _lock = source.lock(name).map_err(SettingsError::Io)?;
        let original = source.read(name).map_err(|_| SettingsError::Invalid)?;
        let candidate = prepare(original.as_deref())?;
        self.publish_locked(
            &source,
            name,
            target.scope(),
            expected,
            candidate.as_deref(),
            original.is_some(),
        )?;
        Ok(revision(candidate.as_deref()))
    }
}

struct HookSource {
    rule: Option<HookRule>,
    path: PathBuf,
    revision: String,
    inline: Option<RuntimeLayer>,
}

impl HookSource {
    fn candidate(&mut self, rule: Option<HookRule>) -> Result<Option<Vec<u8>>, SettingsError> {
        if let Some(mut layer) = self.inline.take() {
            let rules = layer.hooks.as_mut().ok_or(SettingsError::Invalid)?;
            let old = self.rule.as_ref().ok_or(SettingsError::Invalid)?;
            let index = rules
                .iter()
                .position(|r| r.id == old.id)
                .ok_or(SettingsError::Invalid)?;
            if let Some(rule) = rule {
                rules[index] = rule;
            } else {
                rules.remove(index);
                if rules.is_empty() {
                    layer.hooks = None;
                }
            }
            return encode(layer).map(Some);
        }
        rule.map(|rule| {
            crate::toml_authoring::write(&HookFileDocument {
                enabled: rule.enabled,
                phase: rule.phase,
                handler: rule.handler,
                deadline_seconds: rule.deadline_seconds,
                tool_id: rule.tool_id,
            })
            .map(String::into_bytes)
            .map_err(|_| SettingsError::Invalid)
        })
        .transpose()
    }
}

impl UserConfigManager {
    fn hook_source(
        &self,
        target: &SourceTarget,
        bound: Option<&LocalExecutionEndpoint>,
        id: &str,
    ) -> Result<HookSource, SettingsError> {
        if !HookRule::valid_id(id) {
            return Err(SettingsError::Invalid);
        }
        if let Some(endpoint) = bound {
            if target.workspace() != Some(endpoint.workspace()) {
                return Err(SettingsError::Invalid);
            }
        } else {
            target.validate()?;
        }
        let workspace = target.workspace().is_some();
        let config = self.config_path(target);
        let bytes = read_bytes(target, bound, &config)?;
        let layer = parse_layer(&config, bytes.as_deref().unwrap_or_default(), workspace)
            .map_err(invalid_hook_source)?;
        let path = self
            .resource_root(target)
            .join("hooks")
            .join(format!("{id}.toml"));
        let file = read_bytes(target, bound, &path)?;
        let mut matches = layer.hooks.iter().flatten().filter(|rule| rule.id == id);
        let mut source = if let Some(rule) = matches.next() {
            if matches.next().is_some() || file.is_some() {
                return Err(SettingsError::InvalidHookSource {
                    source_file: Some(config),
                    reason: format!("duplicate hook id '{id}' in the same scope"),
                });
            }
            rule.validate().map_err(|_| SettingsError::Invalid)?;
            HookSource {
                rule: Some(rule.clone()),
                path: config,
                revision: revision(bytes.as_deref()),
                inline: Some(layer),
            }
        } else {
            let rule = file
                .as_deref()
                .map(|bytes| {
                    let doc: HookFileDocument =
                        crate::toml_authoring::parse(bytes).map_err(|_| SettingsError::Invalid)?;
                    doc.into_rule(id.into()).map_err(|_| SettingsError::Invalid)
                })
                .transpose()?;
            HookSource {
                rule,
                path,
                revision: revision(file.as_deref()),
                inline: None,
            }
        };
        if workspace && source.rule.is_none() && id.starts_with("plugin_") {
            let (catalogs, bindings) = self.configured_plugin_components(target, bound)?;
            let mut hooks = Vec::new();
            bindings
                .mount_hooks(&catalogs, &mut hooks)
                .map_err(|_| SettingsError::Invalid)?;
            if let Some(rule) = hooks.into_iter().find(|r| r.workspace && r.id == id) {
                source.rule = Some(rule);
                return Ok(source);
            }
        }
        if let Some(rule) = &mut source.rule {
            rule.workspace = workspace;
            rule.document = Some(if !workspace && source.inline.is_none() {
                super::super::capture::normalize_missing(&source.path)
                    .map_err(|_| SettingsError::Invalid)?
            } else {
                source.path.clone()
            });
            rule.document_revision = Some(source.revision.clone());
        }
        Ok(source)
    }

    pub(crate) fn read_hook(
        &self,
        target: &SourceTarget,
        bound: Option<&LocalExecutionEndpoint>,
        id: &str,
    ) -> Result<(HookRule, String), SettingsError> {
        let rule = self
            .hook_source(target, bound, id)?
            .rule
            .ok_or(SettingsError::Invalid)?;
        let revision = rule.editor_revision();
        Ok((rule, revision))
    }

    pub(crate) fn write_hook(
        &self,
        target: &SourceTarget,
        bound: Option<&LocalExecutionEndpoint>,
        id: &str,
        expected_revision: &str,
        action: HookAction,
    ) -> Result<String, SettingsError> {
        let mut source = self.hook_source(target, bound, id)?;
        if source.rule.as_ref().is_some_and(|r| r.plugin.is_some())
            && !matches!(action, HookAction::Authorize { .. })
        {
            return Err(SettingsError::Invalid);
        }
        let actual = source
            .rule
            .as_ref()
            .map_or_else(String::new, HookRule::editor_revision);
        if actual != expected_revision {
            return Err(conflict(target, expected_revision, actual));
        }
        let rule = match action {
            HookAction::Save { rule } if rule.id == id => Some(rule),
            HookAction::SetEnabled { enabled } => {
                let mut rule = source.rule.clone().ok_or(SettingsError::Invalid)?;
                rule.enabled = enabled;
                Some(rule)
            }
            HookAction::Delete if source.rule.is_some() => None,
            HookAction::Authorize { grant }
                if source.rule.is_some()
                    && grant.rule_id == id
                    && target.workspace() == Some(grant.workspace.as_path()) =>
            {
                return self.save_grant(grant);
            }
            _ => return Err(SettingsError::Invalid),
        };
        if let Some(rule) = &rule {
            rule.validate()
                .map_err(|reason| SettingsError::InvalidHookSource {
                    source_file: Some(source.path.clone()),
                    reason,
                })?;
        }
        let candidate = source.candidate(rule)?;
        self.publish_hook(target, bound, &source.path, &source.revision, |_| {
            Ok(candidate)
        })
    }

    fn save_grant(&self, grant: WorkspaceHookGrant) -> Result<String, SettingsError> {
        grant.validate().map_err(|_| SettingsError::Invalid)?;
        let target = SourceTarget::User;
        let path = self.config_path(&target);
        let bytes = read_bytes(&target, None, &path)?;
        self.publish_hook(&target, None, &path, &revision(bytes.as_deref()), |bytes| {
            let mut layer = parse_layer(&path, bytes.unwrap_or_default(), false)
                .map_err(invalid_hook_source)?;
            let grants = layer.hook_grants.get_or_insert_default();
            grants.retain(|old| old.workspace != grant.workspace || old.rule_id != grant.rule_id);
            grants.push(grant);
            encode(layer).map(Some)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_runtime::configuration::UserConfigSources;

    fn fixture() -> (tempfile::TempDir, UserConfigManager) {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir_all(home.join("rustx")).unwrap();
        let manager = UserConfigManager::new(UserConfigSources {
            config_path: home.join("rustx/rustx.toml"),
            home_directory: home,
            runtime_root: root.path().join("state"),
        })
        .unwrap();
        (root, manager)
    }

    fn rule() -> HookRule {
        serde_json::from_value(serde_json::json!({
            "id":"gate","phase":"pre_tool_use","deadline_seconds":1,
            "handler":{"type":"command","argv":["check"]}
        }))
        .unwrap()
    }

    #[test]
    fn standalone_hook_checks_paths_identity_and_revisions() {
        let (root, manager) = fixture();
        let target = SourceTarget::Workspace {
            directory: root.path().canonicalize().unwrap(),
        };
        let save = || HookAction::Save { rule: rule() };
        for id in ["../gate", "different"] {
            assert!(manager.write_hook(&target, None, id, "", save()).is_err());
        }
        manager
            .write_hook(&target, None, "gate", "", save())
            .unwrap();
        let (value, revision) = manager.read_hook(&target, None, "gate").unwrap();
        assert!(value.enabled && value.workspace);
        assert_eq!(
            manager.hook_catalog(&target, None).unwrap().0[0].revision,
            revision
        );
        let path = value.document.unwrap();
        assert_eq!(
            path,
            target.workspace().unwrap().join(".agents/hooks/gate.toml")
        );
        manager
            .write_hook(
                &target,
                None,
                "gate",
                &revision,
                HookAction::SetEnabled { enabled: false },
            )
            .unwrap();
        assert!(matches!(
            manager.write_hook(&target, None, "gate", &revision, HookAction::Delete),
            Err(SettingsError::Conflict { .. })
        ));
        let (value, revision) = manager.read_hook(&target, None, "gate").unwrap();
        assert!(!value.enabled);
        manager
            .write_hook(&target, None, "gate", &revision, HookAction::Delete)
            .unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn hook_editor_rejects_stale_writes_after_identical_source_moves() {
        let (_root, manager) = fixture();
        let target = SourceTarget::User;
        let save = || HookAction::Save { rule: rule() };
        manager
            .write_hook(&target, None, "gate", "", save())
            .unwrap();
        let (file_rule, file_revision) = manager.read_hook(&target, None, "gate").unwrap();
        let file = file_rule.document.as_ref().unwrap();
        let bytes = std::fs::read(file).unwrap();
        let config = manager.config_path(&target);
        let inline = encode(RuntimeLayer {
            hooks: Some(vec![rule()]),
            ..Default::default()
        })
        .unwrap();
        let check = |stale: &str| {
            for action in [save(), HookAction::Delete] {
                assert!(matches!(
                    manager.write_hook(&target, None, "gate", stale, action),
                    Err(SettingsError::Conflict { .. })
                ));
            }
        };
        std::fs::remove_file(file).unwrap();
        std::fs::write(&config, &inline).unwrap();
        check(&file_revision);
        assert_eq!(std::fs::read(&config).unwrap(), inline);
        let (inline_rule, inline_revision) = manager.read_hook(&target, None, "gate").unwrap();
        assert_eq!(
            manager.hook_catalog(&target, None).unwrap().0[0].revision,
            inline_revision
        );
        assert_eq!(
            crate::runtime::hooks::lifecycle::fingerprint(&file_rule),
            crate::runtime::hooks::lifecycle::fingerprint(&inline_rule)
        );
        std::fs::remove_file(config).unwrap();
        std::fs::write(file, &bytes).unwrap();
        check(&inline_revision);
        assert_eq!(std::fs::read(file).unwrap(), bytes);
    }

    #[test]
    fn inline_hook_changes_preserve_other_rules_and_settings() {
        let (_root, manager) = fixture();
        let target = SourceTarget::User;
        let path = manager.config_path(&target);
        let mut other = rule();
        other.id = "other".into();
        let document = RuntimeLayer {
            hooks: Some(vec![rule(), other.clone()]),
            ..RuntimeLayer::default()
        };
        std::fs::write(&path, encode(document).unwrap()).unwrap();
        let (_, revision) = manager.read_hook(&target, None, "gate").unwrap();
        manager
            .write_hook(&target, None, "gate", &revision, HookAction::Delete)
            .unwrap();
        let saved = parse_layer(&path, &std::fs::read(&path).unwrap(), false).unwrap();
        assert_eq!(saved.hooks, Some(vec![other]));
    }

    #[test]
    fn hook_writer_refuses_redirected_collections() {
        let (root, manager) = fixture();
        let target = SourceTarget::User;
        let hooks = manager.resource_root(&target).join("hooks");
        std::fs::create_dir_all(hooks.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(root.path(), hooks).unwrap();
        assert!(
            manager
                .write_hook(&target, None, "gate", "", HookAction::Save { rule: rule() })
                .is_err()
        );
        assert!(!root.path().join("gate.toml").exists());
    }

    #[test]
    fn grant_replacement_is_scoped_to_workspace_and_rule() {
        let (root, manager) = fixture();
        let grant = |name: &str, digest: &str| WorkspaceHookGrant {
            workspace: root.path().into(),
            rule_id: name.into(),
            execution_digest: digest.repeat(64),
            tool_contract_digest: None,
        };
        manager.save_grant(grant("gate", "a")).unwrap();
        manager.save_grant(grant("other", "b")).unwrap();
        manager.save_grant(grant("gate", "c")).unwrap();
        let path = manager.config_path(&SourceTarget::User);
        let saved = parse_layer(&path, &std::fs::read(&path).unwrap(), false).unwrap();
        assert_eq!(
            saved.hook_grants,
            Some(vec![grant("other", "b"), grant("gate", "c")])
        );
    }
}

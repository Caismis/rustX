use super::{SessionId, SessionRuntimeManager, SourceSettingsError};
use crate::local_runtime::{
    configuration::settings::{SettingsError, SourceTarget},
    session_runtime_manager::LocalExecutionEndpoint,
};
use crate::runtime::hooks::{HookAction, HookRule, WorkspaceHookGrant};
use std::sync::Arc;

impl SessionRuntimeManager {
    pub(crate) async fn hook_detail(
        &self,
        target: SourceTarget,
        endpoint: Option<Arc<LocalExecutionEndpoint>>,
        session: Option<&SessionId>,
        id: String,
    ) -> Result<(HookRule, String, Option<WorkspaceHookGrant>), SourceSettingsError> {
        let owner = self.clone();
        let source = target.clone();
        let bound = endpoint.clone();
        let (rule, revision) = Self::blocking(move || {
            owner
                .configuration
                .read_hook(&source, bound.as_deref(), &id)
        })
        .await?;
        let grant = if rule.workspace && rule.enabled {
            self.inspect_hook_grant(&target, endpoint, session, &rule)
                .await
                .unwrap_or_default()
        } else {
            None
        };
        Ok((rule, revision, grant))
    }

    pub(crate) async fn write_hook(
        &self,
        target: SourceTarget,
        endpoint: Option<Arc<LocalExecutionEndpoint>>,
        session: Option<&SessionId>,
        id: String,
        expected: String,
        action: HookAction,
    ) -> Result<(), SourceSettingsError> {
        let publication = if let HookAction::Authorize { grant } = &action {
            let (_, revision, inspected) = self
                .hook_detail(target.clone(), endpoint.clone(), session, id.clone())
                .await?;
            if revision != expected || inspected.as_ref() != Some(grant) {
                return Err(SourceSettingsError::Source(SettingsError::Invalid));
            }
            SourceTarget::User
        } else {
            target.clone()
        };
        let owner = self.clone();
        Self::blocking(move || {
            let application = endpoint.is_none().then(|| owner.applications.lock());
            let result = owner.configuration.write_hook(
                &target,
                endpoint.as_deref(),
                &id,
                &expected,
                action,
            );
            if result.is_err() && !matches!(result, Err(SettingsError::Committed)) {
                return result.map(|_| ());
            }
            let mut application = application.unwrap_or_else(|| owner.applications.lock());
            if publication.workspace().is_some()
                && let Some(endpoint) = &endpoint
            {
                owner.capture_registered_creation_source(&mut application, endpoint);
            }
            owner
                .finish_source_transaction(
                    &publication,
                    publication.workspace().is_some(),
                    application,
                    result,
                )
                .map(|_| ())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_execution_support::ExecutionFixture;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn hook_editor_reviews_the_bound_command_and_rejects_forged_grants() {
        let workspace = tempfile::tempdir().unwrap();
        let client = ExecutionFixture::new(workspace.path());
        let manager = &client.manager;
        let endpoint = client.scope.endpoint().unwrap();
        let target = SourceTarget::Workspace {
            directory: endpoint.workspace().to_owned(),
        };
        let rule: HookRule = serde_json::from_value(serde_json::json!({
            "id":"check", "phase":"stop","deadline_seconds":2,
            "handler":{"type":"command","argv":["/bin/echo","ok"]}
        }))
        .unwrap();
        let write = |expected: String, action| {
            manager.write_hook(
                target.clone(),
                Some(endpoint.clone()),
                None,
                "check".into(),
                expected,
                action,
            )
        };
        write(String::new(), HookAction::Save { rule })
            .await
            .unwrap();
        let read =
            || manager.hook_detail(target.clone(), Some(endpoint.clone()), None, "check".into());
        let (_, revision, grant) = read().await.unwrap();
        let grant = grant.unwrap();
        let mut forged = grant.clone();
        forged.execution_digest = "0".repeat(64);
        assert!(
            write(revision.clone(), HookAction::Authorize { grant: forged })
                .await
                .is_err()
        );
        write(revision.clone(), HookAction::Authorize { grant })
            .await
            .unwrap();
        let rows = manager
            .hook_catalog(target.clone(), Some(endpoint.clone()), None)
            .await
            .unwrap();
        assert_eq!(
            rows[0].status,
            crate::runtime::hooks::CatalogStatus::VerificationRequired
        );
        write(revision, HookAction::SetEnabled { enabled: false })
            .await
            .unwrap();
        let (rule, revision, grant) = read().await.unwrap();
        assert!(!rule.enabled && grant.is_none());
        write(revision, HookAction::Delete).await.unwrap();
        assert!(read().await.is_err());
    }

    #[tokio::test]
    async fn plugin_hook_uses_bound_authorization_without_creating_a_standalone_rule() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().join(".agents/plugins/kit");
        std::fs::create_dir_all(root.join("hooks")).unwrap();
        std::fs::write(root.join("plugin.json"),serde_json::json!({
            "$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"kit","extensions":{"rustx":{"hooks":["gate"]}}
        }).to_string()).unwrap();
        std::fs::write(root.join("hooks/gate.toml"),"phase='stop'\ndeadline_seconds=2\n[handler]\ntype='command'\nargv=['/bin/echo','ok']\n").unwrap();
        std::fs::write(
            workspace.path().join("rustx.toml"),
            "[plugin_packages.kit]\nenabled=true\n",
        )
        .unwrap();
        let client = ExecutionFixture::new(workspace.path());
        let manager = &client.manager;
        let endpoint = client.scope.endpoint().unwrap();
        let target = SourceTarget::Workspace {
            directory: endpoint.workspace().to_owned(),
        };
        let id = "plugin_kit__gate";
        let (rule, revision, grant) = manager
            .hook_detail(target.clone(), Some(endpoint.clone()), None, id.into())
            .await
            .unwrap();
        assert!(rule.workspace && rule.plugin.is_some());
        let write = |action| {
            manager.write_hook(
                target.clone(),
                Some(endpoint.clone()),
                None,
                id.into(),
                revision.clone(),
                action,
            )
        };
        assert!(write(HookAction::Delete).await.is_err());
        write(HookAction::Authorize {
            grant: grant.unwrap(),
        })
        .await
        .unwrap();
        assert_eq!(
            manager
                .hook_catalog(target, Some(endpoint), None)
                .await
                .unwrap()
                .len(),
            0
        );
        assert!(root.join("hooks/gate.toml").exists());
    }
}

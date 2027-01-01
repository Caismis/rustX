use super::super::{LocalExecutionEndpoint, SessionExecutionScope};
use super::{Arc, SessionId, SessionRuntimeManager};
use crate::local_runtime::{
    config::resolve_mcp_bindings,
    configuration::{capture::read_bound_mcp, settings::SourceTarget},
    mcp_resources,
    probes::PROBE_TIMEOUT,
};
use crate::runtime::{
    hooks::{HookHandler, HookRule, WorkspaceHookGrant, lifecycle, mcp_execution_digest},
    identity::McpServerId,
    resources::SourceScope,
};
use crate::tools::{
    mcp::{
        catalog_store::{self, CatalogKey},
        hydrate_client_credentials_with_scope_until,
    },
    workspace::Workspace,
};
use std::{collections::BTreeMap, time::Instant};

impl SessionRuntimeManager {
    pub(crate) async fn inspect_hook_grant(
        &self,
        target: &SourceTarget,
        endpoint: Option<Arc<LocalExecutionEndpoint>>,
        session: Option<&SessionId>,
        rule: &HookRule,
    ) -> Result<Option<WorkspaceHookGrant>, String> {
        let (Some(directory), Some(endpoint)) = (target.workspace(), endpoint) else {
            return Ok(None);
        };
        if !rule.workspace || directory.as_os_str() != endpoint.workspace().as_os_str() {
            return Ok(None);
        }
        let Some(admission) = endpoint.admission() else {
            return Ok(None);
        };
        let owner = SessionId::parse(admission.session.as_str())
            .map_err(|_| "Invalid hook execution identity")?;
        if session.is_some_and(|session| session != &owner) {
            return Ok(None);
        }
        let scope = SessionExecutionScope::for_client(owner, endpoint);
        let (execution_digest, tool_contract_digest) = match &rule.handler {
            HookHandler::Command { .. } => {
                let Some(digest) =
                    lifecycle::inspect_command_digest(&scope, &self.credentials, directory, rule)
                        .await
                else {
                    return Ok(None);
                };
                (digest, None)
            }
            HookHandler::McpTool { server, tool, .. } => {
                let Some((digest, contract)) =
                    self.inspect_mcp_hook(scope, server, tool, rule).await
                else {
                    return Ok(None);
                };
                (digest, Some(contract))
            }
        };
        let grant = WorkspaceHookGrant {
            workspace: directory.to_owned(),
            rule_id: rule.id.clone(),
            execution_digest,
            tool_contract_digest,
        };
        grant.validate()?;
        Ok(Some(grant))
    }

    async fn inspect_mcp_hook(
        &self,
        scope: SessionExecutionScope,
        server: &McpServerId,
        tool: &str,
        rule: &HookRule,
    ) -> Option<(String, String)> {
        let endpoint = scope.endpoint().ok()?;
        let workspace = Workspace::for_session(endpoint.workspace(), scope.clone()).ok()?;
        let root = self.configuration.resource_root(&SourceTarget::User);
        let id = server.clone();
        let mut document = tokio::task::spawn_blocking(move || {
            let bytes = read_bound_mcp(&endpoint).ok()?;
            let mut catalog =
                mcp_resources::load_with_workspace(Some(&root), Some(endpoint.workspace()), |_| {
                    Ok(bytes)
                });
            if !catalog.invalid_scopes.is_empty() {
                return None;
            }
            let mut document = catalog.definitions.remove(&id)?.ok()?.resolve();
            if catalog.locations.get(&id)?.scope == SourceScope::Workspace {
                document.client_owned = true;
                document.workspace_source = true;
            }
            Some(document)
        })
        .await
        .ok()??;
        document.oauth_home = Some(self.configuration.sources.home_directory.clone());
        let digest = mcp_execution_digest(workspace.root(), server, &document, rule);
        let mut binding = resolve_mcp_bindings(&BTreeMap::from([(server.clone(), document)]))
            .ok()?
            .remove(server)?;
        if !binding.credentials.client_owned {
            binding.credentials.capture(self.credentials.clone());
        }
        if !hydrate_client_credentials_with_scope_until(
            server,
            &mut binding,
            &scope,
            Instant::now() + PROBE_TIMEOUT,
            &self.configuration.resource_io,
        )
        .await
        {
            return None;
        }
        let key = CatalogKey::for_source(
            self.configuration.runtime_root(),
            server,
            &binding,
            &workspace,
        )?;
        Some((digest, retained_contract_digest(key, tool).await?))
    }
}

async fn retained_contract_digest(key: CatalogKey, name: &str) -> Option<String> {
    let mut page = catalog_store::first(key).await.ok()??;
    loop {
        if let Some(contract) = page.tools.iter().find(|tool| tool.name == name) {
            return Some(lifecycle::mcp_contract_digest(contract));
        }
        let next = page.offset + page.tools.len();
        if page.tools.is_empty() || next >= page.total {
            return None;
        }
        page = catalog_store::continuation(key, page.version, next)
            .await
            .ok()??;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::mcp::{
        CanonicalMcpTool, McpDiscoveryOutcome, McpNegotiatedCapabilities, McpServerBinding,
        catalog_store::{CatalogPublication, McpCatalogSnapshot},
    };
    use serde_json::json;

    #[tokio::test]
    async fn hook_inspection_requires_a_retained_contract_including_its_output_schema() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let workspace = Workspace::new(root).unwrap();
        let server = McpServerId::new("fixture");
        let binding: McpServerBinding = serde_json::from_value(json!({
            "transport": {"transport":"streamable_http", "endpoint":"https://example.test/mcp", "headers":{}},
            "policy": rustx_transcript::tools::types::ToolInvocationPolicy::default(),
        })).unwrap();
        let key = CatalogKey::for_source(root, &server, &binding, &workspace).unwrap();
        assert!(retained_contract_digest(key, "check").await.is_none());
        let publication = CatalogPublication::capture(key).unwrap();
        let mut contract = CanonicalMcpTool {
            name: "check".into(),
            description: String::new(),
            title: None,
            icons: vec![],
            annotations: None,
            app_uri: None,
            input_schema: json!({"type":"object"}).into(),
            output_schema: Some(json!({"type":"object","required":["approved"]}).into()),
        };
        let digest = lifecycle::fingerprint(&contract);
        contract.app_uri = Some("ui://check/view".into());
        let snapshot = McpCatalogSnapshot::new(Arc::new(McpDiscoveryOutcome {
            instructions: None,
            capabilities: McpNegotiatedCapabilities {
                tools: true,
                resources: false,
            },
            server: crate::tools::mcp::catalog::McpServerDisplay::default(),
            tools: vec![contract],
        }));
        publication.begin().unwrap().publish(snapshot, || false);
        assert_eq!(retained_contract_digest(key, "check").await, Some(digest));
        assert!(retained_contract_digest(key, "other").await.is_none());
        publication.invalidate();
        assert!(retained_contract_digest(key, "check").await.is_none());
    }
}

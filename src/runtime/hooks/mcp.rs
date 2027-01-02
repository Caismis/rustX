use super::{HookHandler, HookRule, decode_reply, lifecycle::mcp_contract_digest};
use crate::capabilities::HookBindings;
use crate::local_runtime::config::CurrentRuntimeConfig;
use crate::tools::mcp::{CanonicalMcpTool, McpRuntimeBinding};
use rustx_transcript::hooks::{HookOutcome, HookPhase};
use rustx_transcript::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
use rustx_transcript::runtime::types::CancellationReason;
use serde_json::{Value, json};
use std::time::Instant;

pub(super) struct McpHook {
    binding: McpRuntimeBinding,
    contract: CanonicalMcpTool,
    transport: String,
}

impl McpHook {
    pub(super) fn resolve(
        bindings: Option<&HookBindings>,
        config: &CurrentRuntimeConfig,
        rule: &HookRule,
    ) -> Result<Self, super::CatalogStatus> {
        use super::CatalogStatus::{HandlerUnavailable, TargetChanged};
        let transport = super::mcp_authority(config, rule).ok_or(TargetChanged)?;
        let HookHandler::McpTool { server, tool, .. } = &rule.handler else {
            return Err(HandlerUnavailable);
        };
        let binding = bindings
            .and_then(|bindings| bindings.resolve(server))
            .ok_or(HandlerUnavailable)?;
        let contract = binding.hook_contract(tool).ok_or(HandlerUnavailable)?;
        let document = config.mcp_servers.get(server).ok_or(HandlerUnavailable)?;
        if rule.workspace || document.client_owned || document.workspace_source {
            let digest = mcp_contract_digest(&contract);
            if !config.hook_grants.iter().any(|g| {
                Some(&g.workspace) == config.hook_workspace.as_ref()
                    && g.rule_id == rule.id
                    && g.execution_digest == transport
                    && g.tool_contract_digest.as_deref() == Some(digest.as_str())
            }) {
                return Err(TargetChanged);
            }
        }
        Ok(Self {
            binding,
            contract,
            transport,
        })
    }
    pub(super) fn target(&self) -> Value {
        json!({"transport":self.transport,"contract":mcp_contract_digest(&self.contract)})
    }
    pub(super) async fn run(
        self,
        phase: HookPhase,
        fields: &serde_json::Map<String, Value>,
        event: &Value,
        deadline: Instant,
        cancel: CancellationSignal,
        authorized: super::DispatchAuthority,
    ) -> super::HookResult {
        let arguments = match super::arguments::arguments(phase, fields, Some(event)) {
            Ok(args) => Value::Object(args),
            Err(detail) => return HookOutcome::HandlerFailed { detail }.into(),
        };
        if rustx_bounded_json::encode_capped_bytes(
            &arguments,
            rustx_execution_protocol::process::MAX_PROCESS_DATA_BYTES,
        )
        .is_err()
        {
            return HookOutcome::HandlerFailed {
                detail: "resolved MCP arguments exceed the hook input limit".into(),
            }
            .into();
        }
        let input = arguments.clone();
        let signal = cancel.child();
        let execution =
            ExecutionCancellation::detached(signal.clone(), CancellationReason::RuntimeShutdown);
        let call = tokio::spawn(async move {
            self.binding
                .call_hook(&self.contract, arguments, &execution, &authorized)
                .await
        });
        tokio::pin!(call);
        let reply = tokio::select! {
            biased;
            result=&mut call=>result,
            ()=tokio::time::sleep_until(deadline.into())=>{
                signal.cancel();
                let result=call.await;
                if matches!(&result,Ok(Err(HookOutcome::HandlerFailed{..}))) {return HookOutcome::TimedOut.into();}
                result
            }
        };
        match reply {
            Ok(Ok(value)) => {
                let Ok(bytes) = rustx_bounded_json::encode_capped_bytes(
                    &value,
                    rustx_execution_protocol::process::MAX_PROCESS_DATA_BYTES,
                ) else {
                    return super::HookResult {
                        outcome: HookOutcome::HandlerFailed {
                            detail: "MCP structured reply exceeds the hook output limit".into(),
                        },
                        evidence: Some(rustx_transcript::hooks::HookEvidence::McpTool {
                            arguments: input,
                            reply: None,
                            reply_omitted: true,
                        }),
                    };
                };
                super::HookResult {
                    outcome: decode_reply(phase, &bytes),
                    evidence: Some(rustx_transcript::hooks::HookEvidence::McpTool {
                        arguments: input,
                        reply: Some(value),
                        reply_omitted: false,
                    }),
                }
            }
            Ok(Err(outcome)) => outcome.into(),
            Err(_) => HookOutcome::OutcomeUnknown.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_hook_grant_ignores_display_metadata_but_tracks_behavior_hints() {
        // Persisted before behavior hints were part of the canonical tool.
        let saved_digest = "47248021628b7c8255a02160e69352a68c3137eddb3d3afb6cde27b5e3eaf68b";
        let digest = |annotations: Value| {
            let wire = serde_json::from_value::<rmcp::model::Tool>(json!({
                "name": "lookup", "inputSchema": {"type": "object"}, "annotations": annotations,
                "_meta": {"ui": {"resourceUri": "ui://lookup/view"}}
            }))
            .unwrap();
            let contract = CanonicalMcpTool::try_from(wire).unwrap();
            assert_eq!(contract.app_uri.as_deref(), Some("ui://lookup/view"));
            mcp_contract_digest(&contract)
        };
        assert_eq!(digest(json!({"title": "Lookup"})), saved_digest);
        assert_ne!(
            digest(json!({"title": "Lookup", "readOnlyHint": true})),
            saved_digest
        );
    }
}

//! A hook borrows the published MCP generation without creating a Tool invocation.
use super::{HookHandler, HookRule, decode_reply, lifecycle::fingerprint};
use crate::capabilities::HookBindings;
use crate::local_runtime::config::CurrentRuntimeConfig;
use crate::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
use crate::runtime::types::CancellationReason;
use crate::tools::mcp::{CanonicalMcpTool, McpRuntimeBinding};
use rustx_types::hooks::{HookOutcome, HookPhase};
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
            let digest = fingerprint(&contract);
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
        json!({"transport":self.transport,"contract":fingerprint(&self.contract)})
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
                // Native MCP keeps the correlated response and physical settlement owner.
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
                        evidence: Some(rustx_types::hooks::HookEvidence::McpTool {
                            arguments: input,
                            reply: None,
                            reply_omitted: true,
                        }),
                    };
                };
                super::HookResult {
                    outcome: decode_reply(phase, &bytes),
                    evidence: Some(rustx_types::hooks::HookEvidence::McpTool {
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

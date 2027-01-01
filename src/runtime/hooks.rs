//! Hook configuration and phase-specific command reply decoding.
mod arguments;
mod command;
pub(crate) mod lifecycle;
mod mcp;
use crate::runtime::identity::ToolId;
use rustx_transcript::hooks::{HookDecision, HookOutcome, HookPhase};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HookRule {
    #[serde(default = "enabled", skip_serializing_if = "is_enabled")]
    pub enabled: bool,
    pub id: String,
    pub phase: HookPhase,
    pub handler: HookHandler,
    #[schemars(range(min = 0.001, max = 9_223_372_036_854_775.807))]
    pub deadline_seconds: rustx_execution_protocol::Seconds,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<ToolId>,
    #[serde(skip)]
    pub workspace: bool,
    #[serde(skip)]
    pub(crate) plugin: Option<rustx_declarations::plugins::PluginBindingKey>,
    #[serde(skip)]
    pub(crate) document: Option<PathBuf>,
    #[serde(skip)]
    pub(crate) document_revision: Option<String>,
}

/// One standalone hook; its identity is exclusively the source file stem.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HookFileDocument {
    #[serde(default = "enabled", skip_serializing_if = "is_enabled")]
    pub enabled: bool,
    pub phase: HookPhase,
    pub handler: HookHandler,
    #[schemars(range(min = 0.001, max = 9_223_372_036_854_775.807))]
    pub deadline_seconds: rustx_execution_protocol::Seconds,
    #[serde(default)]
    pub tool_id: Option<ToolId>,
}

fn enabled() -> bool {
    true
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "Serde passes a reference to skip_serializing_if"
)]
fn is_enabled(value: &bool) -> bool {
    *value
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HookAction {
    Save { rule: HookRule },
    Delete,
    SetEnabled { enabled: bool },
    Authorize { grant: WorkspaceHookGrant },
}

impl HookFileDocument {
    pub(crate) fn into_rule(self, id: String) -> Result<HookRule, String> {
        let rule = HookRule {
            id,
            enabled: self.enabled,
            phase: self.phase,
            handler: self.handler,
            deadline_seconds: self.deadline_seconds,
            tool_id: self.tool_id,
            workspace: false,
            plugin: None,
            document: None,
            document_revision: None,
        };
        rule.validate()?;
        Ok(rule)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum HookHandler {
    Command {
        #[schemars(length(min = 1))]
        argv: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<PathBuf>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        sensitive_env: BTreeMap<String, crate::credentials::EnvironmentReference>,
    },
    McpTool {
        server: crate::runtime::identity::McpServerId,
        tool: String,
        arguments: serde_json::Map<String, serde_json::Value>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceHookGrant {
    pub workspace: PathBuf,
    pub rule_id: String,
    pub execution_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_contract_digest: Option<String>,
}

impl WorkspaceHookGrant {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let digest = |value: &str| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        if !self.workspace.is_absolute()
            || self
                .workspace
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
            || self.rule_id.is_empty()
            || !digest(&self.execution_digest)
            || self
                .tool_contract_digest
                .as_deref()
                .is_some_and(|v| !digest(v))
        {
            return Err("invalid Workspace hook grant identity or digest".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HandlerKind {
    Command,
    McpTool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CatalogStatus {
    Disabled,
    Active,
    MissingGrant,
    VerificationRequired,
    TargetChanged,
    HandlerUnavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CatalogRule {
    #[serde(default = "enabled", skip_serializing_if = "is_enabled")]
    pub enabled: bool,
    pub(crate) revision: String,
    pub id: String,
    pub phase: HookPhase,
    pub handler: HandlerKind,
    pub tool_id: Option<ToolId>,
    pub source: crate::runtime::resources::SourceScope,
    #[schemars(with = "String")]
    pub source_file: String,
    pub status: CatalogStatus,
}

impl HookRule {
    pub(crate) fn editor_revision(&self) -> String {
        let source = self
            .document
            .as_ref()
            .map(|path| path.as_os_str().as_encoded_bytes());
        lifecycle::fingerprint(&(source, self))
    }

    pub(crate) fn catalog(
        &self,
        target: &crate::local_runtime::configuration::settings::SourceTarget,
        grants: &[WorkspaceHookGrant],
    ) -> CatalogRule {
        let handler = match self.handler {
            HookHandler::Command { .. } => HandlerKind::Command,
            HookHandler::McpTool { .. } => HandlerKind::McpTool,
        };
        let status = if !self.enabled {
            CatalogStatus::Disabled
        } else if let Some(workspace) = target.workspace() {
            if grants
                .iter()
                .any(|grant| grant.workspace == workspace && grant.rule_id == self.id)
            {
                CatalogStatus::VerificationRequired
            } else {
                CatalogStatus::MissingGrant
            }
        } else {
            CatalogStatus::Active
        };
        CatalogRule {
            enabled: self.enabled,
            revision: self.editor_revision(),
            id: self.id.clone(),
            phase: self.phase,
            handler,
            tool_id: self.tool_id.clone(),
            source: target.scope(),
            source_file: self
                .document
                .as_deref()
                .expect("admitted hook source document")
                .to_string_lossy()
                .into_owned(),
            status,
        }
    }

    pub(crate) fn matches_tool(&self, id: Option<&ToolId>, builtin_name: Option<&str>) -> bool {
        let Some(selector) = &self.tool_id else {
            return true;
        };
        let Some(id) = id else {
            return false;
        };
        if selector == id {
            return true;
        }
        let selector = selector.as_str();
        if let Some(name) = selector.strip_prefix("builtin:") {
            return builtin_name == Some(name);
        }
        selector
            .strip_prefix("mcp:")
            .and_then(|rest| rest.split_once(':'))
            .is_some_and(|(server, tool)| {
                !server.is_empty()
                    && !tool.is_empty()
                    && crate::tools::mcp::mcp_tool_id(
                        &crate::runtime::identity::McpServerId::new(server),
                        tool,
                    ) == id.as_str()
            })
    }
    pub(crate) fn valid_id(id: &str) -> bool {
        (1..=128).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if !Self::valid_id(&self.id) {
            return Err(
                "hook id must contain 1 to 128 ASCII letters, digits, '.', '_' or '-'".into(),
            );
        }
        if !(1..=i64::MAX as u64).contains(&self.deadline_seconds.as_millis()) {
            return Err("hook deadline_seconds must be positive and finite".into());
        }
        if self.tool_id.is_some()
            && !matches!(self.phase, HookPhase::PreToolUse | HookPhase::PostToolUse)
        {
            return Err("hook tool_id requires a tool phase".into());
        }
        match &self.handler {
            HookHandler::Command {
                argv,
                env,
                sensitive_env,
                ..
            } => {
                if argv.first().is_none_or(String::is_empty)
                    || argv.iter().any(|arg| arg.contains('\0'))
                {
                    return Err("hook command requires a valid direct argv".into());
                }
                if env
                    .keys()
                    .chain(sensitive_env.keys())
                    .any(|name| !crate::credentials::valid_environment_name(name))
                    || env.keys().any(|key| sensitive_env.contains_key(key))
                {
                    return Err("invalid or overlapping hook environment binding".into());
                }
            }
            HookHandler::McpTool { tool, .. } if tool.is_empty() => {
                return Err("hook MCP tool name must be nonempty".into());
            }
            HookHandler::McpTool {
                arguments: fields, ..
            } => {
                arguments::arguments(self.phase, fields, None)?;
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply<T> {
    version: u32,
    result: T,
}

#[derive(Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case", deny_unknown_fields)]
enum GateReply {
    Allow,
    Deny { reason: String },
}

#[derive(Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case", deny_unknown_fields)]
enum ObserverReply {
    Observe,
}

#[derive(Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case", deny_unknown_fields)]
enum StopReply {
    Allow,
    ContinueOnce { reason: String },
}

fn reply<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    let reply = serde_json::from_slice::<Reply<T>>(bytes).ok()?;
    (reply.version == 1).then_some(reply.result)
}

pub(crate) type DispatchAuthority = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Serialize, Deserialize)]
pub(crate) struct HookResult {
    outcome: HookOutcome,
    evidence: Option<rustx_transcript::hooks::HookEvidence>,
}

impl From<HookOutcome> for HookResult {
    fn from(outcome: HookOutcome) -> Self {
        Self {
            outcome,
            evidence: None,
        }
    }
}

pub(crate) fn decode_reply(phase: HookPhase, bytes: &[u8]) -> HookOutcome {
    let decision = match phase {
        HookPhase::SessionStart | HookPhase::UserPromptSubmit | HookPhase::PreToolUse => {
            reply::<GateReply>(bytes).map(|result| match result {
                GateReply::Allow => HookDecision::Allow,
                GateReply::Deny { reason } => HookDecision::Deny { reason },
            })
        }
        HookPhase::PostToolUse => {
            reply::<ObserverReply>(bytes).map(|ObserverReply::Observe| HookDecision::Observe)
        }
        HookPhase::Stop => reply::<StopReply>(bytes).map(|result| match result {
            StopReply::Allow => HookDecision::Allow,
            StopReply::ContinueOnce { reason } => HookDecision::ContinueOnce { reason },
        }),
    };
    if let Some(decision) = decision
        && match &decision {
            HookDecision::Deny { reason } | HookDecision::ContinueOnce { reason } => {
                !reason.trim().is_empty()
                    && reason.chars().count()
                        <= rustx_events::interaction::MAX_APPROVAL_DENIAL_REASON_CHARS
            }
            _ => true,
        }
    {
        return HookOutcome::Returned { reply: decision };
    }
    HookOutcome::HandlerFailed {
        detail: "invalid versioned reply for hook phase".into(),
    }
}

pub(crate) fn observe_result(
    event: &mut serde_json::Value,
    result: &rustx_transcript::tools::types::ToolExecutionResult,
) {
    use rustx_bounded_json::encode_capped_bytes;

    #[derive(Serialize)]
    struct Envelope<'a, T> {
        #[serde(flatten)]
        event: &'a serde_json::Value,
        result: T,
    }
    #[derive(Serialize)]
    struct ResultView<'a> {
        status: &'a rustx_transcript::tools::types::ToolExecutionStatus,
        duration_ms: u64,
        exit_code: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        content: Option<&'a [rustx_transcript::tools::types::ToolResultContent]>,
        #[serde(skip_serializing_if = "Option::is_none")]
        content_omitted: Option<bool>,
    }
    #[derive(Serialize)]
    struct StatusOnly<'a> {
        status: &'a rustx_transcript::tools::types::ToolExecutionStatus,
    }
    fn bounded_event<T: Serialize>(
        event: &serde_json::Value,
        result: T,
    ) -> Option<serde_json::Value> {
        let bytes = encode_capped_bytes(
            &Envelope { event, result },
            rustx_execution_protocol::process::MAX_PROCESS_DATA_BYTES,
        )
        .ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    if let Some(object) = event.as_object_mut() {
        object.remove("result");
    }
    let mut view = ResultView {
        status: &result.status,
        duration_ms: result.duration_ms,
        exit_code: result.exit_code,
        content: Some(&result.content),
        content_omitted: None,
    };
    if let Some(complete) = bounded_event(event, &view) {
        *event = complete;
        return;
    }
    view.content = None;
    view.content_omitted = Some(true);
    if let Some(with_status) = bounded_event(event, &view) {
        *event = with_status;
        return;
    }
    if let Some(with_status) = bounded_event(
        event,
        StatusOnly {
            status: &result.status,
        },
    ) {
        *event = with_status;
    } else if let Some(omitted) = bounded_event(event, serde_json::json!({"omitted":"size"})) {
        *event = omitted;
    }
}

pub(crate) fn mcp_authority(
    config: &crate::local_runtime::config::CurrentRuntimeConfig,
    rule: &HookRule,
) -> Option<String> {
    if !rule.enabled {
        return None;
    }
    let HookHandler::McpTool { server, tool, .. } = &rule.handler else {
        return None;
    };
    let document = config.mcp_servers.get(server)?;
    if document.paused
        || matches!(
            rustx_declarations::runtime::permission::resource::resolve_resource_permission(
                document.tools.get(tool).and_then(|entry| entry.permissions),
                document.permissions,
                config.approval_mode
            ),
            rustx_declarations::runtime::permission::resource::ResourcePermissionValue::Deny
                | rustx_declarations::runtime::permission::resource::ResourcePermissionValue::Ask
        )
    {
        return None;
    }
    let workspace = config.hook_workspace.as_ref()?;
    let digest = mcp_execution_digest(workspace, server, document, rule);
    if (rule.workspace || document.client_owned || document.workspace_source)
        && !config.hook_grants.iter().any(|grant| {
            &grant.workspace == workspace
                && grant.rule_id == rule.id
                && grant.execution_digest == digest
                && grant.tool_contract_digest.is_some()
        })
    {
        return None;
    }
    Some(digest)
}

pub(crate) fn mcp_execution_digest(
    workspace: &std::path::Path,
    server: &crate::runtime::identity::McpServerId,
    document: &crate::local_runtime::config::McpServerDocument,
    rule: &HookRule,
) -> String {
    lifecycle::fingerprint(&(
        workspace,
        server,
        document.client_owned,
        document.workspace_source,
        document,
        rule.workspace,
        rule,
    ))
}

#[cfg(test)]
mod observation_tests {
    use super::observe_result;
    use rustx_execution_protocol::process::MAX_PROCESS_DATA_BYTES;
    use rustx_transcript::tools::types::{
        ToolExecutionResult, ToolExecutionStatus, ToolResultContent,
    };
    use serde_json::{Value, json};

    fn result() -> ToolExecutionResult {
        serde_json::from_value(json!({"status":{"type":"success"}, "duration_ms":1,
            "exit_code":0, "content":[]}))
        .unwrap()
    }
    fn event_with_size(size: usize) -> Value {
        let mut event = json!({"version":1,"phase":"post_tool_use","arguments":{"text":""}});
        let base = serde_json::to_vec(&event).unwrap().len();
        event["arguments"]["text"] = "x".repeat(size - base).into();
        event
    }

    #[test]
    fn observer_preserves_complete_results_through_the_exact_envelope_cap() {
        let result = result();
        let result_value =
            json!({"status":result.status,"duration_ms":1,"exit_code":0,"content":[]});
        let overhead = serde_json::to_vec(&json!({"result":result_value}))
            .unwrap()
            .len()
            - 1;
        for spare in [0, 1, 25, 105] {
            let mut event = event_with_size(MAX_PROCESS_DATA_BYTES - overhead - spare);
            let mut expected = event.clone();
            expected["result"] = result_value.clone();
            assert_eq!(
                serde_json::to_vec(&expected).unwrap().len(),
                MAX_PROCESS_DATA_BYTES - spare
            );
            observe_result(&mut event, &result);
            assert_eq!(event, expected);
        }
    }

    #[test]
    fn observer_keeps_status_when_oversized_content_is_omitted() {
        let mut result = result();
        result.content = vec![ToolResultContent::Json {
            value: json!("x".repeat(MAX_PROCESS_DATA_BYTES * 8)),
        }];
        let mut event = event_with_size(MAX_PROCESS_DATA_BYTES - 100);
        observe_result(&mut event, &result);
        assert_eq!(event["result"]["status"], json!({"type":"success"}));
        assert_eq!(event["result"]["content_omitted"], true);
        assert!(event["result"].get("content").is_none());
        assert!(serde_json::to_vec(&event).unwrap().len() <= MAX_PROCESS_DATA_BYTES);
    }

    #[test]
    fn observer_preserves_status_when_only_the_status_fits() {
        let result = result();
        let mut event = event_with_size(MAX_PROCESS_DATA_BYTES - 40);
        observe_result(&mut event, &result);
        assert_eq!(event["result"], json!({"status":{"type":"success"}}));
        assert!(serde_json::to_vec(&event).unwrap().len() <= MAX_PROCESS_DATA_BYTES);
    }

    #[test]
    fn observer_never_overflows_the_event_for_an_omission_or_huge_status() {
        for spare in [0, 1, 40, 100] {
            let mut result = result();
            result.status = ToolExecutionStatus::Failed {
                error: "x".repeat(MAX_PROCESS_DATA_BYTES * 8),
            };
            let mut event = event_with_size(MAX_PROCESS_DATA_BYTES - spare);
            observe_result(&mut event, &result);
            assert!(serde_json::to_vec(&event).unwrap().len() <= MAX_PROCESS_DATA_BYTES);
        }
    }
}

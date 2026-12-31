use super::{HookHandler, HookRule, command::CommandOperation};
use crate::credentials::CredentialSnapshot;
use crate::durable::hooks::HookStore;
use crate::durable::{
    ConversationStore, ConversationStoreError,
    hooks::{FrozenHook, HookClaimResult, HookFence, HookOccurrence, HookRunState},
};
use crate::local_runtime::config::CurrentRuntimeConfig;
use crate::local_runtime::session_runtime_manager::SessionExecutionScope;
use crate::runtime::cancellation::CancellationSignal;
use crate::runtime::identity::{AttemptId, ConversationId, ToolCallId, ToolId, TurnId};
use chrono::Utc;
use rustx_types::hooks::{HookDecision, HookDisposition, HookOutcome, HookPhase};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

struct VerifiedTarget {
    rule_revision: String,
    grant_revision: String,
    binding: Option<rustx_execution_protocol::Admission>,
    status: super::CatalogStatus,
}

pub(crate) struct LifecycleHooks {
    verified: RwLock<std::collections::BTreeMap<String, VerifiedTarget>>,
    policy: Arc<RwLock<Arc<CurrentRuntimeConfig>>>,
    pub(crate) bindings: std::sync::OnceLock<crate::capabilities::HookBindings>,
    credentials: CredentialSnapshot,
    scope: Option<SessionExecutionScope>,
    workspace: std::path::PathBuf,
    pub(crate) after_run_shutdown: CancellationSignal,
    pub(crate) parent: Option<crate::runtime::subagent::ipc::jobs::Client>,
}

pub(crate) struct PhaseInput {
    pub builtin_name: Option<String>,
    pub call_id: Option<ToolCallId>,
    pub tool_id: Option<ToolId>,
    pub event: Value,
}

pub(crate) struct PhaseIdentity<'a> {
    pub ledger_anchor: Option<&'a crate::runtime::identity::MessageId>,
    pub phase: HookPhase,
    pub conversation: &'a ConversationId,
    pub attempt: Option<&'a AttemptId>,
    pub turn: Option<TurnId>,
    pub key: String,
}

#[derive(Default)]
pub(crate) struct ChainDecision {
    pub deny: Option<String>,
    pub continuation: Option<String>,
    pub gates: Vec<(HookFence, HookDisposition)>,
}

pub(crate) fn fingerprint(value: &impl serde::Serialize) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).expect("serializable hook identity"))
    )
}

pub(crate) fn mcp_contract_digest(tool: &crate::tools::mcp::CanonicalMcpTool) -> String {
    if tool.app_uri.is_none() {
        return fingerprint(tool);
    }
    fingerprint(&crate::tools::mcp::CanonicalMcpTool {
        app_uri: None,
        ..tool.clone()
    })
}

pub(crate) fn scoped_id(rule: &HookRule) -> String {
    format!(
        "{}:{}",
        if rule.workspace { "workspace" } else { "user" },
        rule.id
    )
}

fn frozen_rule(frozen: &FrozenHook, phase: HookPhase) -> Option<HookRule> {
    let mut rule: HookRule = serde_json::from_value(frozen.authored_rule.clone()).ok()?;
    rule.workspace = match frozen.scoped_rule_id.split_once(':')? {
        ("workspace", id) if id == rule.id => true,
        ("user", id) if id == rule.id => false,
        _ => return None,
    };
    (rule.phase == phase
        && rule.deadline_seconds == frozen.deadline_seconds
        && fingerprint(&rule) == frozen.source_revision
        && rule.validate().is_ok())
    .then_some(rule)
}

fn has_scoped_rule(policy: &CurrentRuntimeConfig, frozen: &HookRule) -> bool {
    policy
        .hooks
        .iter()
        .any(|rule| rule.enabled && rule.workspace == frozen.workspace && rule.id == frozen.id)
}

fn command_digest(operation: &CommandOperation, rule: &HookRule) -> String {
    fingerprint(&(&operation.target, rule.workspace, rule))
}

pub(crate) async fn inspect_command_digest(
    scope: &SessionExecutionScope,
    credentials: &CredentialSnapshot,
    workspace: &std::path::Path,
    rule: &HookRule,
) -> Option<String> {
    let deadline = Instant::now()
        + rule
            .deadline_seconds
            .duration()
            .min(Duration::from_secs(3600));
    let operation = CommandOperation::prepare(
        scope,
        &rule.handler,
        credentials,
        deadline,
        CancellationSignal::new(),
    )
    .await
    .ok()?;
    (operation.target.workspace == workspace).then(|| command_digest(&operation, rule))
}

fn has_command_authority(
    policy: &CurrentRuntimeConfig,
    frozen: &HookRule,
    workspace: &std::path::Path,
    digest: &str,
) -> bool {
    has_scoped_rule(policy, frozen)
        && (!frozen.workspace
            || policy.hook_grants.iter().any(|grant| {
                grant.rule_id == frozen.id
                    && grant.workspace == workspace
                    && grant.execution_digest == digest
            }))
}

impl LifecycleHooks {
    pub(crate) fn new(
        policy: Arc<CurrentRuntimeConfig>,
        credentials: CredentialSnapshot,
        scope: Option<SessionExecutionScope>,
        workspace: std::path::PathBuf,
    ) -> Self {
        Self {
            after_run_shutdown: CancellationSignal::new(),
            parent: None,
            verified: RwLock::default(),
            policy: Arc::new(RwLock::new(policy)),
            credentials,
            scope,
            workspace,
            bindings: std::sync::OnceLock::default(),
        }
    }
    pub(crate) fn publish(&self, policy: Arc<CurrentRuntimeConfig>) {
        *self.policy.write().expect("hook policy") = policy;
        self.verified.write().expect("hook authorization").clear();
    }
    pub(crate) fn policy(&self) -> Arc<CurrentRuntimeConfig> {
        self.policy.read().expect("hook policy").clone()
    }

    fn note_authorization(
        &self,
        rule: &HookRule,
        policy: &CurrentRuntimeConfig,
        status: super::CatalogStatus,
    ) {
        let binding = self
            .scope
            .as_ref()
            .and_then(|scope| scope.endpoint().ok())
            .and_then(|endpoint| endpoint.admission().cloned());
        self.verified.write().expect("hook authorization").insert(
            scoped_id(rule),
            VerifiedTarget {
                rule_revision: rule.editor_revision(),
                grant_revision: fingerprint(&policy.hook_grants),
                binding,
                status,
            },
        );
    }

    pub(crate) fn project_authorization(
        &self,
        rows: &mut [super::CatalogRule],
        workspace: &std::path::Path,
        grants: &str,
    ) {
        if self.workspace != workspace {
            return;
        }
        let binding = self
            .scope
            .as_ref()
            .and_then(|scope| scope.endpoint().ok())
            .and_then(|endpoint| endpoint.admission().cloned());
        let verified = self.verified.read().expect("hook authorization");
        for row in rows {
            if let Some(VerifiedTarget {
                rule_revision: revision,
                grant_revision,
                binding: observed,
                status,
            }) = verified.get(&format!("workspace:{}", row.id))
                && revision == &row.revision
                && grant_revision == grants
                && observed == &binding
                && binding.is_some()
            {
                row.status = *status;
            }
        }
    }

    pub(crate) async fn freeze_target(
        &self,
        policy: &CurrentRuntimeConfig,
        rule: &HookRule,
        phase: HookPhase,
        admission_deadline: Instant,
        cancel: CancellationSignal,
    ) -> Option<Value> {
        let scoped = scoped_id(rule);
        if let Some(parent) = &self.parent {
            return parent.freeze_hook(scoped, admission_deadline).await;
        }
        let Some(grant) = (!rule.workspace).then_some(None).or_else(|| {
            policy
                .hook_grants
                .iter()
                .find(|grant| grant.rule_id == rule.id && grant.workspace == self.workspace)
                .map(Some)
        }) else {
            tracing::warn!(rule=%scoped,"Workspace hook lacks a User grant");
            return None;
        };
        let target = match (&rule.handler, &self.scope) {
            (HookHandler::Command { .. }, Some(scope)) => {
                let until = admission_deadline.min(
                    Instant::now()
                        + rule
                            .deadline_seconds
                            .duration()
                            .min(Duration::from_secs(3600)),
                );
                match CommandOperation::prepare(
                    scope,
                    &rule.handler,
                    &self.credentials,
                    until,
                    cancel,
                )
                .await
                {
                    Ok(operation) => {
                        let digest = command_digest(&operation, rule);
                        if grant.is_some_and(|grant| {
                            grant.execution_digest != digest
                                || grant.workspace != operation.target.workspace
                        }) {
                            self.note_authorization(
                                rule,
                                policy,
                                super::CatalogStatus::TargetChanged,
                            );
                            tracing::warn!(rule=%scoped,"Workspace hook execution identity does not match its User grant");
                            return None;
                        }
                        self.note_authorization(rule, policy, super::CatalogStatus::Active);
                        json!({"command":operation.target,"digest":digest})
                    }
                    Err(_)
                        if phase == HookPhase::SessionStart
                            && scope
                                .endpoint()
                                .ok()
                                .and_then(|e| e.admission().cloned())
                                .is_none() =>
                    {
                        json!({"await_binding":true,"grant_digest":grant.map(|g|g.execution_digest.clone()),"workspace":self.workspace})
                    }
                    Err(_) => {
                        self.note_authorization(
                            rule,
                            policy,
                            super::CatalogStatus::HandlerUnavailable,
                        );
                        json!({"unavailable":true})
                    }
                }
            }
            (HookHandler::McpTool { server, .. }, _) => {
                return self.freeze_mcp_target(policy, rule, server, phase);
            }
            (HookHandler::Command { .. }, None) if phase == HookPhase::SessionStart => {
                json!({"await_binding":true,"grant_digest":grant.map(|g|g.execution_digest.clone()),"workspace":self.workspace})
            }
            _ => json!({"unavailable":true}),
        };
        Some(target)
    }

    fn freeze_mcp_target(
        &self,
        policy: &CurrentRuntimeConfig,
        rule: &HookRule,
        server: &crate::runtime::identity::McpServerId,
        phase: HookPhase,
    ) -> Option<Value> {
        let scoped = scoped_id(rule);
        if !policy.mcp_servers.contains_key(server) && !rule.workspace {
            return Some(json!({"unavailable":true}));
        }
        let Some(transport) = super::mcp_authority(policy, rule) else {
            self.note_authorization(rule, policy, super::CatalogStatus::TargetChanged);
            tracing::warn!(rule=%scoped,"MCP hook lacks a matching transport grant");
            return None;
        };
        Some(
            match super::mcp::McpHook::resolve(self.bindings.get(), policy, rule) {
                Ok(mcp) => {
                    self.note_authorization(rule, policy, super::CatalogStatus::Active);
                    mcp.target()
                }
                Err(super::CatalogStatus::TargetChanged) => {
                    self.note_authorization(rule, policy, super::CatalogStatus::TargetChanged);
                    tracing::warn!(rule=%scoped, "MCP hook tool contract differs from its User grant");
                    return None;
                }
                Err(_) if phase == HookPhase::SessionStart => {
                    let contract = policy
                        .hook_grants
                        .iter()
                        .find(|grant| {
                            grant.workspace == self.workspace
                                && grant.rule_id == rule.id
                                && grant.execution_digest == transport
                        })
                        .and_then(|grant| grant.tool_contract_digest.as_ref());
                    json!({"transport":transport,"await_catalog":true,"contract":contract})
                }
                Err(status) => {
                    self.note_authorization(rule, policy, status);
                    json!({"unavailable":true})
                }
            },
        )
    }

    pub(crate) async fn freeze(
        &self,
        policy: &CurrentRuntimeConfig,
        identity: PhaseIdentity<'_>,
        inputs: &[PhaseInput],
    ) -> Option<HookOccurrence> {
        let budget = policy
            .phase_budget_seconds
            .get(&identity.phase)
            .copied()
            .unwrap_or(rustx_types::Seconds::from_secs(30));
        let admission_deadline = Instant::now() + budget.duration().min(Duration::from_secs(3600));
        let mut plan = HookOccurrence {
            key: identity.key,
            phase: identity.phase,
            attempt_id: identity.attempt.cloned(),
            turn_id: identity.turn,
            phase_budget_seconds: budget,
            rules: Vec::new(),
        };
        for input in inputs {
            for rule in policy.hooks.iter().filter(|r| {
                r.enabled
                    && r.phase == identity.phase
                    && r.matches_tool(input.tool_id.as_ref(), input.builtin_name.as_deref())
            }) {
                let revision = fingerprint(rule);
                let scoped = scoped_id(rule);
                let Some(target) = self
                    .freeze_target(
                        policy,
                        rule,
                        identity.phase,
                        admission_deadline,
                        CancellationSignal::new(),
                    )
                    .await
                else {
                    continue;
                };
                let mut event = input.event.clone();
                event["version"] = json!(1);
                event["phase"] = json!(identity.phase);
                event["conversation_id"] = json!(identity.conversation);
                if let Some(attempt) = identity.attempt {
                    event["attempt_id"] = json!(attempt);
                }
                if matches!(
                    identity.phase,
                    HookPhase::BeforeModelRequest | HookPhase::AfterRun
                ) {
                    event["turn_id"] = json!(plan.turn_id);
                    event["run_id"] = json!(plan.run_id(identity.conversation, plan.rules.len()));
                }
                if let Some(call) = &input.call_id {
                    event["tool_call_id"] = json!(call);
                }
                if let Some(tool) = &input.tool_id {
                    event["tool_id"] = json!(tool);
                }
                if rustx_bounded_json::encode_capped_bytes(
                    &event,
                    rustx_execution_protocol::process::MAX_PROCESS_DATA_BYTES,
                )
                .is_err()
                {
                    event = json!({"omitted":"input_size"});
                }
                plan.rules.push(FrozenHook {
                    document: rule.document.clone(),
                    document_revision: rule.document_revision.clone(),
                    ledger_anchor: identity.ledger_anchor.cloned(),
                    scoped_rule_id: scoped,
                    source_revision: revision,
                    authored_rule: serde_json::to_value(rule).expect("serializable hook rule"),
                    target,
                    deadline_seconds: rule.deadline_seconds,
                    tool_call_id: input.call_id.clone(),
                    input: event,
                });
            }
        }
        (!plan.rules.is_empty()).then_some(plan)
    }

    pub(crate) async fn dispatch(
        &self,
        rule: &FrozenHook,
        phase: HookPhase,
        deadline: Instant,
        cancel: CancellationSignal,
    ) -> super::HookResult {
        let fail = |detail: &str| {
            super::HookResult::from(HookOutcome::HandlerFailed {
                detail: detail.into(),
            })
        };
        if let Some(parent) = &self.parent {
            return parent.run_hook(rule, deadline, cancel).await;
        }
        if rule.input.get("omitted").is_some() {
            return fail("hook input exceeds the allowed size");
        }
        let policy = self.policy();
        let Some(authored) = frozen_rule(rule, phase) else {
            return fail("frozen hook definition is invalid");
        };
        if !has_scoped_rule(&policy, &authored) {
            return fail("frozen hook authority is no longer available");
        }
        if let HookHandler::McpTool { arguments, .. } = &authored.handler {
            let Ok(mcp) = super::mcp::McpHook::resolve(self.bindings.get(), &policy, &authored)
            else {
                return fail("MCP hook lacks an authorized current tool contract");
            };
            let target = mcp.target();
            if target != rule.target
                && !(phase == HookPhase::SessionStart
                    && rule.target["await_catalog"] == true
                    && target["transport"] == rule.target["transport"]
                    && (rule.target["contract"].is_null()
                        || rule.target["contract"] == target["contract"]))
            {
                return fail("frozen MCP target changed");
            }
            let policy_owner = self.policy.clone();
            let frozen = authored.clone();
            let bindings = self.bindings.get().cloned();
            let authorized: super::DispatchAuthority = Arc::new(move || {
                let current = policy_owner.read().expect("hook authority").clone();
                Instant::now() < deadline
                    && has_scoped_rule(&current, &frozen)
                    && super::mcp::McpHook::resolve(bindings.as_ref(), &current, &frozen)
                        .is_ok_and(|mcp| mcp.target() == target)
            });
            return mcp
                .run(phase, arguments, &rule.input, deadline, cancel, authorized)
                .await;
        }
        let Some(scope) = self.scope.as_ref() else {
            return fail("Execution Client unavailable");
        };
        let deferred = phase == HookPhase::SessionStart && rule.target["await_binding"] == true;
        if !deferred && rule.target["digest"].as_str().is_none() {
            return fail("hook target unavailable at admission");
        }
        if phase == HookPhase::AfterRun {
            self.await_client(deadline, &cancel).await;
        }
        let operation = match CommandOperation::prepare(
            scope,
            &authored.handler,
            &self.credentials,
            deadline,
            cancel.clone(),
        )
        .await
        {
            Ok(op) => op,
            Err(outcome) => return outcome.into(),
        };
        let actual = command_digest(&operation, &authored);
        let expected = rule.target["digest"]
            .as_str()
            .or_else(|| rule.target["grant_digest"].as_str());
        if expected.is_some_and(|digest| digest != actual)
            || operation.target.workspace != self.workspace
            || authored.workspace && expected.is_none()
            || !has_command_authority(&policy, &authored, &self.workspace, &actual)
        {
            return fail("hook target authorization changed");
        }
        let policy_owner = self.policy.clone();
        let workspace = self.workspace.clone();
        let authorized: super::DispatchAuthority = Arc::new(move || {
            let current = policy_owner.read().expect("hook authority").clone();
            Instant::now() < deadline
                && has_command_authority(&current, &authored, &workspace, &actual)
        });
        operation
            .run(
                phase,
                serde_json::to_vec(&rule.input).expect("hook event"),
                deadline,
                cancel,
                authorized,
            )
            .await
    }

    pub(crate) async fn reserve_start(
        &self,
        id: &ConversationId,
        path: &std::path::Path,
    ) -> Result<bool, ConversationStoreError> {
        let policy = self.policy();
        let identity = PhaseIdentity {
            ledger_anchor: None,
            phase: HookPhase::SessionStart,
            conversation: id,
            attempt: None,
            turn: None,
            key: "session-start".into(),
        };
        let input = PhaseInput {
            builtin_name: None,
            call_id: None,
            tool_id: None,
            event: json!({}),
        };
        let Some(plan) = self.freeze(&policy, identity, &[input]).await else {
            return Ok(false);
        };
        let store = crate::durable::SqliteConversationStore::open(id.clone(), path)?;
        store.reserve_hook_occurrence(&plan, None)?;
        Ok(true)
    }

    pub(crate) async fn activate_start(
        &self,
        store: &dyn ConversationStore,
        cancel: CancellationSignal,
    ) -> Result<(), String> {
        let key = "session-start";
        let plan = store
            .read_hook_occurrence(key)
            .map_err(|e| e.to_string())?
            .ok_or("missing reserved SessionStart occurrence")?;
        let owner = uuid::Uuid::new_v4().to_string();
        store
            .recover_hook_owner(key, &owner)
            .map_err(|e| e.to_string())?;
        let rows = store.read_hook_runs(key).map_err(|e| e.to_string())?;
        let remaining = store
            .checkpoint_hook_budget(key, Utc::now())
            .map_err(|e| e.to_string())?;
        let started = Instant::now();
        let config = self.policy();
        let needs_client = rows
            .iter()
            .filter(|row| row.state == HookRunState::Pending)
            .any(|row| {
                frozen_rule(&row.rule, plan.phase).is_some_and(|rule| {
                    has_scoped_rule(&config, &rule)
                        && match &rule.handler {
                            HookHandler::Command { .. } => true,
                            HookHandler::McpTool { server, .. } => {
                                config.mcp_servers.get(server).is_some_and(|doc| {
                                    doc.url.is_none()
                                        || doc.client_owned
                                            && (matches!(
                                                doc.auth,
                                                Some(crate::mcp_oauth::McpAuth::Bearer { .. })
                                            ) || !doc.sensitive_headers.is_empty()
                                                || !doc.sensitive_env.is_empty())
                                })
                            }
                        }
                })
            });
        if needs_client {
            self.await_client(started + Duration::from_millis(remaining), &cancel)
                .await;
        }
        let decision = self
            .chain_owned(store, &plan, None, started, cancel, &owner)
            .await
            .map_err(|e| e.to_string())?;
        decision.deny.map_or(Ok(()), Err)
    }

    pub(crate) async fn resume_after_run(
        &self,
        store: &dyn ConversationStore,
        plan: &HookOccurrence,
    ) -> Result<(), ConversationStoreError> {
        let owner = uuid::Uuid::new_v4().to_string();
        store.recover_hook_owner(&plan.key, &owner)?;
        self.chain_owned(
            store,
            plan,
            None,
            Instant::now(),
            self.after_run_shutdown.clone(),
            &owner,
        )
        .await?;
        Ok(())
    }

    async fn await_client(&self, deadline: Instant, cancel: &CancellationSignal) {
        while self
            .scope
            .as_ref()
            .and_then(|scope| scope.endpoint().ok())
            .and_then(|endpoint| endpoint.admission().cloned())
            .is_none()
        {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                () = tokio::time::sleep_until(deadline.into()) => break,
                () = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    }

    pub(crate) async fn chain(
        &self,
        store: &dyn ConversationStore,
        plan: &HookOccurrence,
        call: Option<&ToolCallId>,
        started: Instant,
        cancel: CancellationSignal,
    ) -> Result<ChainDecision, ConversationStoreError> {
        self.chain_owned(
            store,
            plan,
            call,
            started,
            cancel,
            &uuid::Uuid::new_v4().to_string(),
        )
        .await
    }

    pub(crate) async fn recover_input(
        &self,
        store: &dyn ConversationStore,
        plan: &HookOccurrence,
    ) -> Result<(), ConversationStoreError> {
        let owner = uuid::Uuid::new_v4().to_string();
        store.recover_hook_owner(&plan.key, &owner)?;
        let decision = self
            .chain_owned(
                store,
                plan,
                None,
                Instant::now(),
                CancellationSignal::new(),
                &owner,
            )
            .await?;
        store.record_submission_decision(&plan.key, decision.deny.as_deref(), &decision.gates)
    }

    async fn execute_rule(
        &self,
        store: &dyn ConversationStore,
        plan: &HookOccurrence,
        ordinal: usize,
        started: Instant,
        cancel: &CancellationSignal,
        owner: &str,
    ) -> Result<(HookOutcome, Option<HookFence>), ConversationStoreError> {
        let rule = &plan.rules[ordinal];
        let elapsed = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let claim_time = Instant::now();
        let claim = || store.claim_hook_run(&plan.key, ordinal, owner, Utc::now(), elapsed());
        let claim = if matches!(
            plan.phase,
            HookPhase::AfterRun | HookPhase::BeforeModelRequest
        ) {
            let Some(claimed) = cancel.with_active(claim) else {
                return Ok((HookOutcome::OutcomeUnknown, None));
            };
            claimed
        } else {
            claim()
        };
        let (outcome, fence) = match claim? {
            HookClaimResult::Claimed(claim) => {
                let deadline = claim_time
                    + claim
                        .deadline_seconds
                        .duration()
                        .min(Duration::from_secs(3600));
                let outcome = self
                    .dispatch(rule, plan.phase, deadline, cancel.clone())
                    .await;
                store.record_hook_evidence(
                    &claim.fence,
                    &outcome.outcome,
                    outcome.evidence.as_ref(),
                    elapsed(),
                )?;
                (outcome.outcome, Some(claim.fence))
            }
            HookClaimResult::BudgetExhausted => (HookOutcome::PhaseBudgetExhausted, None),
            HookClaimResult::AlreadyClaimed => {
                let rows = store.read_hook_runs(&plan.key)?;
                let row = &rows[ordinal];
                if !matches!(
                    row.state,
                    HookRunState::ResultRecorded | HookRunState::Settled
                ) {
                    return Err(ConversationStoreError::TransactionInvalid(
                        "hook requires owner reconciliation".into(),
                    ));
                }
                if row.state == HookRunState::ResultRecorded
                    && row.fence.as_ref().is_none_or(|f| f.owner_id != owner)
                {
                    return Err(ConversationStoreError::TransactionInvalid(
                        "hook result belongs to another owner".into(),
                    ));
                }
                (
                    row.outcome.clone().unwrap_or(HookOutcome::OutcomeUnknown),
                    (row.state == HookRunState::ResultRecorded)
                        .then(|| row.fence.clone())
                        .flatten(),
                )
            }
        };
        Ok((outcome, fence))
    }

    pub(crate) async fn chain_owned(
        &self,
        store: &dyn ConversationStore,
        plan: &HookOccurrence,
        call: Option<&ToolCallId>,
        started: Instant,
        cancel: CancellationSignal,
        owner: &str,
    ) -> Result<ChainDecision, ConversationStoreError> {
        let mut resolution = ChainDecision::default();
        let mut skipped = None;
        for (ordinal, _) in plan
            .rules
            .iter()
            .enumerate()
            .filter(|(_, r)| call.is_none() || r.tool_call_id.as_ref() == call)
        {
            if cancel.is_cancelled() {
                if matches!(
                    plan.phase,
                    HookPhase::AfterRun | HookPhase::BeforeModelRequest
                ) {
                    break;
                }
                store.retire_hook_run(
                    &plan.key,
                    ordinal,
                    HookDisposition::DisplacedByCancellation,
                )?;
                if plan.phase == HookPhase::SessionStart {
                    resolution.deny = Some("hook displaced by cancellation".into());
                }
                continue;
            }
            if let Some(disposition) = skipped {
                store.retire_hook_run(&plan.key, ordinal, disposition)?;
                continue;
            }
            let (outcome, fence) = self
                .execute_rule(store, plan, ordinal, started, &cancel, owner)
                .await?;
            if plan.phase == HookPhase::BeforeModelRequest {
                continue;
            }
            let disposition = if cancel.is_cancelled() {
                if plan.phase == HookPhase::SessionStart {
                    resolution.deny = Some("hook displaced by cancellation".into());
                }
                if plan.phase == HookPhase::PostToolUse {
                    HookDisposition::ObservedBeforeAttemptTerminal
                } else {
                    HookDisposition::DisplacedByCancellation
                }
            } else {
                match (&outcome, plan.phase) {
                    (
                        HookOutcome::Returned {
                            reply: HookDecision::Allow,
                        },
                        _,
                    ) => HookDisposition::Applied,
                    (
                        HookOutcome::Returned {
                            reply: HookDecision::ContinueOnce { reason },
                        },
                        HookPhase::Stop,
                    ) => {
                        resolution.continuation = Some(reason.clone());
                        skipped = Some(HookDisposition::SkippedAfterDecision);
                        HookDisposition::Applied
                    }
                    (_, HookPhase::AfterRun | HookPhase::PostToolUse) => HookDisposition::Observed,
                    (_, HookPhase::Stop) => {
                        skipped = Some(HookDisposition::SkippedAfterPriorFailure);
                        HookDisposition::Applied
                    }
                    _ => {
                        resolution.deny = Some(match outcome {
                            HookOutcome::Returned {
                                reply: HookDecision::Deny { reason },
                            } => reason,
                            HookOutcome::HandlerFailed { detail } => detail,
                            _ => "lifecycle hook did not authorize this operation".into(),
                        });
                        skipped = Some(HookDisposition::SkippedAfterDecision);
                        HookDisposition::Denied
                    }
                }
            };
            if let Some(fence) = fence {
                if matches!(
                    plan.phase,
                    HookPhase::PreToolUse | HookPhase::UserPromptSubmit | HookPhase::Stop
                ) {
                    resolution.gates.push((fence, disposition));
                } else {
                    store.settle_hook_run(&fence, disposition)?;
                }
            }
        }
        Ok(resolution)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable::{CanonicalStore, SqliteConversationStore};
    use crate::session_execution_support::ExecutionFixture;

    fn start_policy(budget: u64) -> Arc<CurrentRuntimeConfig> {
        let layer = crate::local_runtime::authoring::RuntimeLayer {
        hooks:Some(serde_json::from_value(serde_json::json!([{"id":"open","phase":"session_start","deadline_seconds":10,"handler":{"type":"command","argv":["/bin/sh","-c",r#"cat >/dev/null && echo started >> session-starts && printf '%s' '{"version":1,"result":{"decision":"allow"}}'"#]}}])).unwrap()),
        phase_budget_seconds:Some([(rustx_types::hooks::HookPhase::SessionStart,rustx_types::Seconds::from_millis(budget))].into()),
        ..Default::default()
    };
        Arc::new(layer.resolve().unwrap())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn hook_pending_start_retains_its_admitted_handler_and_deadline_after_edits() {
        for bound_at_admission in [false, true] {
            let private = tempfile::tempdir().unwrap();
            let workspace = tempfile::tempdir().unwrap();
            let db = private.path().join("conversation.sqlite");
            let id = ConversationId::generate();
            let store = SqliteConversationStore::open(id.clone(), &db).unwrap();
            store.initialize(&[]).unwrap();
            let client = ExecutionFixture::new(workspace.path());
            let policy = start_policy(10000);
            let creation = LifecycleHooks::new(
                policy.clone(),
                CredentialSnapshot::default(),
                bound_at_admission.then(|| client.scope.clone()),
                workspace.path().into(),
            );
            assert!(creation.reserve_start(&id, &db).await.unwrap());
            drop(store);
            let mut changed = (*policy).clone();
            changed.hooks[0].deadline_seconds = rustx_types::Seconds::from_millis(1);
            changed.hooks[0].document = Some("/relocated/rustx.toml".into());
            changed.hooks[0].document_revision = Some("new-document".into());
            if let HookHandler::Command { argv, .. } = &mut changed.hooks[0].handler {
                argv[2] = "touch edited-handler-ran".into();
            }
            changed.phase_budget_seconds.insert(
                HookPhase::SessionStart,
                rustx_types::Seconds::from_millis(1),
            );
            changed.hook_grants.push(super::super::WorkspaceHookGrant {
                workspace: workspace.path().into(),
                rule_id: "unrelated".into(),
                execution_digest: "e".repeat(64),
                tool_contract_digest: None,
            });
            let live = LifecycleHooks::new(
                Arc::new(changed),
                CredentialSnapshot::default(),
                Some(client.scope.clone()),
                workspace.path().into(),
            );
            let reopened = SqliteConversationStore::open(id, &db).unwrap();
            reopened
                .start_hook_budget("session-start", Utc::now())
                .unwrap();
            live.activate_start(&reopened, CancellationSignal::new())
                .await
                .unwrap();
            assert_eq!(
                std::fs::read_to_string(workspace.path().join("session-starts")).unwrap(),
                "started\n"
            );
            assert!(!workspace.path().join("edited-handler-ran").exists());
            let saved = reopened
                .read_hook_occurrence("session-start")
                .unwrap()
                .unwrap();
            assert_eq!(saved.phase_budget_seconds.as_millis(), 10000);
            assert_eq!(saved.rules[0].deadline_seconds.as_millis(), 10000);
            assert_eq!(
                frozen_rule(&saved.rules[0], saved.phase).unwrap(),
                policy.hooks[0]
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn hook_pending_workspace_start_requires_its_original_scoped_authority_and_grant() {
        for revoke in ["unrelated", "grant", "scope"] {
            let private = tempfile::tempdir().unwrap();
            let workspace = tempfile::tempdir().unwrap();
            let db = private.path().join("conversation.sqlite");
            let id = ConversationId::generate();
            let store = SqliteConversationStore::open(id.clone(), &db).unwrap();
            store.initialize(&[]).unwrap();
            let client = ExecutionFixture::new(workspace.path());
            let mut policy = (*start_policy(10000)).clone();
            policy.hooks[0].workspace = true;
            let digest = inspect_command_digest(
                &client.scope,
                &CredentialSnapshot::default(),
                workspace.path(),
                &policy.hooks[0],
            )
            .await
            .unwrap();
            policy.hook_grants.push(super::super::WorkspaceHookGrant {
                workspace: workspace.path().into(),
                rule_id: "open".into(),
                execution_digest: digest,
                tool_contract_digest: None,
            });
            let hooks = LifecycleHooks::new(
                Arc::new(policy.clone()),
                CredentialSnapshot::default(),
                Some(client.scope.clone()),
                workspace.path().into(),
            );
            assert!(hooks.reserve_start(&id, &db).await.unwrap());
            policy.hooks[0].deadline_seconds = rustx_types::Seconds::from_millis(1);
            match revoke {
                "unrelated" => policy.hook_grants.push(super::super::WorkspaceHookGrant {
                    workspace: workspace.path().into(),
                    rule_id: "different".into(),
                    execution_digest: "e".repeat(64),
                    tool_contract_digest: None,
                }),
                "grant" => policy.hook_grants.clear(),
                "scope" => policy.hooks[0].workspace = false,
                _ => unreachable!(),
            }
            hooks.publish(Arc::new(policy));
            store
                .start_hook_budget("session-start", Utc::now())
                .unwrap();
            let result = hooks
                .activate_start(&store, CancellationSignal::new())
                .await;
            assert_eq!(result.is_ok(), revoke == "unrelated", "{revoke}");
            assert_eq!(
                workspace.path().join("session-starts").exists(),
                revoke == "unrelated",
                "{revoke}"
            );
        }
    }

    #[test]
    fn hook_command_dispatch_fence_checks_only_the_frozen_scoped_authority_and_grant() {
        let mut policy = (*start_policy(10000)).clone();
        policy.hooks[0].workspace = true;
        let frozen = policy.hooks[0].clone();
        let workspace = std::path::Path::new("/workspace");
        let grant = super::super::WorkspaceHookGrant {
            workspace: workspace.into(),
            rule_id: frozen.id.clone(),
            execution_digest: "a".repeat(64),
            tool_contract_digest: None,
        };
        let digest = grant.execution_digest.clone();
        policy.hook_grants.push(grant.clone());
        policy.hooks[0].deadline_seconds = rustx_types::Seconds::from_millis(1);
        assert!(has_command_authority(&policy, &frozen, workspace, &digest));
        policy.hook_grants.push(super::super::WorkspaceHookGrant {
            rule_id: "unrelated".into(),
            ..grant
        });
        assert!(has_command_authority(&policy, &frozen, workspace, &digest));
        policy.hook_grants.remove(0);
        assert!(!has_command_authority(&policy, &frozen, workspace, &digest));
        policy.hooks[0].workspace = false;
        assert!(!has_command_authority(&policy, &frozen, workspace, &digest));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn hook_session_start_reserves_before_binding_and_never_replays_on_reopen() {
        let private = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let db = private.path().join("conversation.sqlite");
        let id = ConversationId::generate();
        let store = SqliteConversationStore::open(id.clone(), &db).unwrap();
        store.initialize(&[]).unwrap();
        let policy = start_policy(10000);
        let creation = LifecycleHooks::new(
            policy.clone(),
            CredentialSnapshot::default(),
            None,
            workspace.path().into(),
        );
        let mut disabled = (*policy).clone();
        disabled.hooks[0].enabled = false;
        creation.publish(Arc::new(disabled));
        assert!(!creation.reserve_start(&id, &db).await.unwrap());
        creation.publish(policy.clone());
        assert!(creation.reserve_start(&id, &db).await.unwrap());
        assert!(!workspace.path().join("session-starts").exists());
        store
            .start_hook_budget("session-start", Utc::now())
            .unwrap();
        let client = ExecutionFixture::new(workspace.path());
        let live = LifecycleHooks::new(
            policy,
            CredentialSnapshot::default(),
            Some(client.scope.clone()),
            workspace.path().into(),
        );
        live.activate_start(&store, CancellationSignal::new())
            .await
            .unwrap();
        drop(store);
        let reopened = SqliteConversationStore::open(id, &db).unwrap();
        reopened
            .start_hook_budget("session-start", Utc::now())
            .unwrap();
        live.activate_start(&reopened, CancellationSignal::new())
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(workspace.path().join("session-starts")).unwrap(),
            "started\n"
        );
        assert_eq!(
            reopened.read_hook_runs("session-start").unwrap()[0].state,
            HookRunState::Settled
        );
    }

    #[tokio::test]
    async fn hook_session_start_missing_client_exhausts_its_original_budget() {
        let private = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let db = private.path().join("conversation.sqlite");
        let id = ConversationId::generate();
        let store = SqliteConversationStore::open(id.clone(), &db).unwrap();
        store.initialize(&[]).unwrap();
        let hooks = LifecycleHooks::new(
            start_policy(25),
            CredentialSnapshot::default(),
            None,
            workspace.path().into(),
        );
        hooks.reserve_start(&id, &db).await.unwrap();
        store
            .start_hook_budget("session-start", Utc::now())
            .unwrap();
        assert!(
            hooks
                .activate_start(&store, CancellationSignal::new())
                .await
                .is_err()
        );
        let rows = store.read_hook_runs("session-start").unwrap();
        assert_eq!(rows[0].outcome, Some(HookOutcome::PhaseBudgetExhausted));
        assert!(!workspace.path().join("session-starts").exists());
    }
}

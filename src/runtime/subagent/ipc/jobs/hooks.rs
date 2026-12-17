//! The child owns its durable hook claims. Only the parent resolves handlers,
//! credentials and grants, through its live Session policy.
use super::{Client, Service, descriptor, receive, send};
use crate::durable::hooks::FrozenHook;
use crate::runtime::{
    cancellation::CancellationSignal,
    hooks::{
        HookResult, HookRule,
        lifecycle::{LifecycleHooks, fingerprint, scoped_id},
    },
    identity::{ConversationId, ToolId},
    subagent::{ResolvedSubagentTool, SubagentRegistry, ipc::SubagentChildSpec},
};
use rustx_types::{
    Seconds,
    hooks::{HookOutcome, HookPhase},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::net::UnixStream;

// Source ownership is deliberately absent from the authored HookRule format.
#[derive(Clone, Serialize, Deserialize)]
struct SelectedRule {
    workspace: bool,
    document: Option<std::path::PathBuf>,
    revision: Option<String>,
    rule: HookRule,
}

#[derive(Serialize, Deserialize, Default)]
pub(super) struct Selection {
    rules: Vec<SelectedRule>,
    budgets: BTreeMap<HookPhase, Seconds>,
}

// Both ends of this Unix socket use the host monotonic clock. Sample in
// opposite orders so translating the Instant never extends its budget.
#[derive(Serialize, Deserialize)]
pub(super) struct HookDeadline(Duration);

impl HookDeadline {
    fn now() -> Duration {
        rustix::time::clock_gettime(rustix::time::ClockId::Monotonic)
            .try_into()
            .expect("nonnegative monotonic clock")
    }

    fn capture(deadline: Instant) -> Self {
        let now = Self::now();
        Self(now.saturating_add(deadline.saturating_duration_since(Instant::now())))
    }

    fn local(&self, limit: Duration) -> Instant {
        let now = Instant::now();
        now + self
            .0
            .saturating_sub(Self::now())
            .min(limit)
            .min(Duration::from_secs(3600))
    }
}

#[derive(Serialize, Deserialize)]
pub(super) enum Request {
    Freeze(String, HookDeadline),
    Dispatch(Box<FrozenHook>, HookDeadline),
}

pub(super) struct Authority {
    pub(super) selection: Selection,
    runtime: Option<Arc<LifecycleHooks>>,
    conversation: ConversationId,
    tools: BTreeMap<ToolId, Option<String>>,
}

impl Authority {
    pub(super) fn new(agents: &SubagentRegistry, spec: &SubagentChildSpec) -> io::Result<Self> {
        let ids = &spec.resolved.selection.hooks;
        let mut selection = Selection::default();
        if !ids.is_empty() {
            let policy = agents
                .hooks
                .as_ref()
                .ok_or(io::ErrorKind::NotConnected)?
                .policy();
            selection.rules = policy
                .hooks
                .iter()
                .filter(|rule| {
                    rule.enabled && ids.get(&scoped_id(rule)) == Some(&fingerprint(rule))
                })
                .map(|rule| SelectedRule {
                    workspace: rule.workspace,
                    document: rule.document.clone(),
                    revision: rule.document_revision.clone(),
                    rule: rule.clone(),
                })
                .collect();
            if selection.rules.len() != ids.len() {
                return Err(io::Error::other(
                    "selected child hook unavailable or changed",
                ));
            }
            selection.budgets.clone_from(&policy.phase_budget_seconds);
        }
        Ok(Self {
            selection,
            runtime: agents.hooks.clone(),
            conversation: spec.child_conversation_id.clone(),
            tools: spec
                .resolved
                .tools
                .iter()
                .map(|tool| match tool {
                    ResolvedSubagentTool::Builtin { tool_id, name, .. } => {
                        (tool_id.clone(), Some(name.clone()))
                    }
                    ResolvedSubagentTool::Source { tool_id, .. } => (tool_id.clone(), None),
                })
                .collect(),
        })
    }

    fn accepts(&self, rule: &HookRule, frozen: &FrozenHook) -> bool {
        if frozen.source_revision != fingerprint(rule)
            || frozen.authored_rule != serde_json::json!(rule)
            || frozen.input["conversation_id"] != serde_json::json!(self.conversation)
            || frozen.input["phase"] != serde_json::json!(rule.phase)
            || frozen.input["version"] != 1
            || rustx_bounded_json::encode_capped_bytes(
                &frozen.input,
                rustx_execution_protocol::process::MAX_PROCESS_DATA_BYTES,
            )
            .is_err()
        {
            return false;
        }
        match rule.phase {
            HookPhase::PreToolUse | HookPhase::PostToolUse => {
                let Ok(tool) = serde_json::from_value::<ToolId>(frozen.input["tool_id"].clone())
                else {
                    return false;
                };
                frozen.tool_call_id.is_some()
                    && frozen.input["tool_call_id"] == serde_json::json!(frozen.tool_call_id)
                    && self
                        .tools
                        .get(&tool)
                        .is_some_and(|name| rule.matches_tool(Some(&tool), name.as_deref()))
            }
            HookPhase::Stop => true,
            _ => false,
        }
    }

    pub(super) async fn serve(
        &self,
        mut peer: UnixStream,
        request: Request,
        stop: CancellationSignal,
    ) -> io::Result<()> {
        let Some(runtime) = &self.runtime else {
            return Ok(());
        };
        let (id, budget) = match &request {
            Request::Freeze(id, budget) => (id, budget),
            Request::Dispatch(frozen, budget) => (&frozen.scoped_rule_id, budget),
        };
        let Some(rule) = self
            .selection
            .rules
            .iter()
            .map(|selected| &selected.rule)
            .find(|rule| scoped_id(rule) == *id)
        else {
            return Ok(());
        };
        let policy = runtime.policy();
        if !policy.hooks.iter().any(|live| {
            live.enabled && scoped_id(live) == *id && fingerprint(live) == fingerprint(rule)
        }) {
            return Ok(());
        }
        let deadline = budget.local(rule.deadline_seconds.duration());
        if Instant::now() >= deadline {
            match request {
                Request::Freeze(..) => {
                    let _ = send(&mut peer, &Option::<Value>::None).await;
                }
                Request::Dispatch(..) => {
                    let _ = send(&mut peer, &HookResult::from(HookOutcome::TimedOut)).await;
                }
            }
            return Ok(());
        }
        match request {
            Request::Freeze(..) => {
                let target = tokio::select! {
                    biased;
                    () = stop.cancelled() => return Ok(()),
                    _ = receive::<()>(&mut peer) => {
                        stop.cancel();
                        return Ok(());
                    }
                    target = runtime.freeze_target(&policy, rule, rule.phase, deadline, stop.clone()) => target,
                };
                let _ = send(&mut peer, &target).await;
            }
            Request::Dispatch(frozen, _) if self.accepts(rule, &frozen) => {
                let run = runtime.dispatch(&frozen, rule.phase, deadline, stop.clone());
                tokio::pin!(run);
                let result = tokio::select! {
                    result=&mut run=>result,
                    _=receive::<()>(&mut peer)=>{stop.cancel();run.await}
                };
                let _ = send(&mut peer, &result).await;
            }
            Request::Dispatch(..) => {}
        }
        Ok(())
    }
}

impl Client {
    pub(crate) fn configure_hooks(
        &self,
        policy: &mut crate::local_runtime::config::CurrentRuntimeConfig,
    ) {
        policy.phase_budget_seconds.clone_from(&self.hooks.budgets);
        policy.hooks = self
            .hooks
            .rules
            .iter()
            .cloned()
            .map(|mut selected| {
                selected.rule.workspace = selected.workspace;
                selected.rule.document = selected.document;
                selected.rule.document_revision = selected.revision;
                selected.rule
            })
            .collect();
    }

    async fn hook_request(&self, request: Request) -> io::Result<UnixStream> {
        let (mut caller, peer) = UnixStream::pair()?;
        descriptor::send(&self.channel, [&peer.into_std()?]).await?;
        send(&mut caller, &Service::Hook(request)).await?;
        Ok(caller)
    }

    pub(crate) async fn freeze_hook(&self, id: String, deadline: Instant) -> Option<Value> {
        let request = Request::Freeze(id, HookDeadline::capture(deadline));
        let response = async {
            let mut caller = self.hook_request(request).await?;
            receive::<Option<Value>>(&mut caller).await
        };
        tokio::time::timeout_at(deadline.into(), response)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_else(|| Some(serde_json::json!({"unavailable":true})))
    }

    pub(crate) async fn run_hook(
        &self,
        rule: &FrozenHook,
        deadline: Instant,
        cancel: CancellationSignal,
    ) -> HookResult {
        let request = Request::Dispatch(Box::new(rule.clone()), HookDeadline::capture(deadline));
        let mut caller = tokio::select! {
            biased;
            () = tokio::time::sleep_until(deadline.into()) => return HookOutcome::TimedOut.into(),
            result = self.hook_request(request) => match result {
                Ok(caller) => caller,
                Err(_) => return HookOutcome::OutcomeUnknown.into(),
            }
        };
        self.dispatched
            .store(true, std::sync::atomic::Ordering::Release);
        let (mut reader, mut writer) = caller.split();
        let reply = receive(&mut reader);
        tokio::pin!(reply);
        tokio::select! {
            reply=&mut reply=>reply,
            ()=cancel.cancelled()=>{let _=send(&mut writer,&()).await;reply.await}
            ()=tokio::time::sleep_until(deadline.into())=>{let _=send(&mut writer,&()).await;reply.await}
        }
        .unwrap_or_else(|_| HookOutcome::OutcomeUnknown.into())
    }
}

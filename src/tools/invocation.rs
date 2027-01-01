//! Caller-independent foreground execution and physical settlement authority.
//!
//! Fixed callers submit through one native leaf boundary. Their orchestration
//! and publication remain outside the driver.

mod bash;
pub(crate) use bash::{
    AgentBash, JobAuthority, command_budget, dispatch_bash, is_native_bash, resolve_background,
};
mod leaf;
mod programmatic;

pub(crate) use leaf::{
    FixedLeafArguments, InvocationControlFailure, LeafInvocationError, LeafInvocationEvent,
    NativeInvocationScope, WorkflowBashIo, invoke_fixed_leaf,
};
pub(crate) use programmatic::ProgrammaticInvocationScope;
pub(crate) use programmatic::ProgrammaticOutput;

#[derive(Clone)]
pub(crate) struct NativeInvocationServices {
    pub task: Option<std::sync::Arc<crate::runtime::permission::PermissionTaskEvidence>>,
    pub lifecycle: crate::agent::AttemptLifecycle,
    pub runtime: crate::tools::runtime::ConversationToolRuntime,
    pub clock: std::sync::Arc<dyn MonotonicClock>,
    pub leaf_policy: ToolExecutionDeadlinePolicy,
    pub execution: rustx_events::runtime::interaction::InteractionExecution,
    pub descendants: NativeChildScope,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Review {
    ModeCleared,
    HumanApproved,
}

pub(crate) enum Authorization {
    Granted(Review),
    Stopped(ToolExecutionResult),
}

use crate::runtime::wait::NativeWait;
use crate::tools::native::support::failed_result;
use std::sync::Arc;

pub(crate) enum ApprovalOwner<'a> {
    Direct {
        store: &'a Arc<rustx_session::Session>,
        attempt: &'a rustx_identity::AttemptId,
        occurrence: &'a rustx_transcript::message::types::ToolCallOccurrenceRef,
        previous: Option<Arc<rustx_session::wait::ApprovalWait>>,
    },
    Child(NativeWait),
}

pub(crate) struct Approval<'a> {
    pub principal: &'a rustx_identity::AgentId,
    pub turn: u32,
    pub prepared: &'a crate::tools::executor::PreparedInvocation,
    pub owner: ApprovalOwner<'a>,
}

impl Approval<'_> {
    fn pending(&self) -> bool {
        match &self.owner {
            ApprovalOwner::Direct { previous, .. } => previous.is_some(),
            ApprovalOwner::Child(wait) => wait.previous_approval.is_some(),
        }
    }

    fn bind(
        self,
        permission: rustx_declarations::runtime::permission::resource::ResourcePermissionValue,
    ) -> Option<NativeWait> {
        let mut wait = match self.owner {
            ApprovalOwner::Direct {
                store,
                attempt,
                occurrence,
                previous,
            } => {
                let mut wait = NativeWait::direct(
                    store.clone(),
                    attempt.clone(),
                    self.prepared.invocation.id.clone(),
                    occurrence,
                );
                wait.previous_approval = previous;
                wait
            }
            ApprovalOwner::Child(wait) => wait,
        };
        let intent = rustx_session::wait::ApprovalIntent {
            permission,
            tool: rustx_session::work::ToolIntent {
                principal: self.principal.clone(),
                turn: self.turn,
                invocation: self.prepared.invocation.clone(),
            },
            target: self
                .prepared
                .mutation_target
                .as_ref()
                .map(|t| (t.path().to_owned(), t.original())),
        };
        if wait
            .previous_approval
            .as_ref()
            .is_some_and(|old| old.intent != intent)
        {
            return None;
        }
        wait.approval = Some(Arc::new(intent));
        Some(wait)
    }
}

pub(crate) fn resource_permission(
    prepared: &crate::tools::executor::PreparedInvocation,
    subagent: Option<&crate::runtime::subagent::NativeExecutionContext>,
    mode: rustx_declarations::runtime::permission::mode::ExecutionPermissionMode,
) -> rustx_declarations::runtime::permission::resource::ResourcePermissionValue {
    use rustx_declarations::runtime::permission::resource::ResourcePermissionValue::{Ask, Deny};
    let mut permission_arguments = std::borrow::Cow::Borrowed(&prepared.invocation.arguments);
    if prepared.invocation.tool_name == crate::tools::native::SUBAGENT_TOOL_NAME
        && let Some(object) = permission_arguments.to_mut().as_object_mut()
    {
        object
            .entry("profile")
            .or_insert_with(|| serde_json::json!("general-purpose"));
    }
    if prepared.invocation.tool_name == crate::tools::native::agents::NAMES[1]
        && let Some(target) = &prepared.agent_target
        && let Some(name) = subagent.and_then(|context| context.named_agent_for_id(&target.agent))
        && let Some(object) = permission_arguments.to_mut().as_object_mut()
    {
        object.insert("profile".into(), serde_json::Value::String(name));
    }
    let resource =
        rustx_declarations::runtime::permission::resource::effective_invocation_resource_permission(
            prepared.resource_permissions,
            &prepared.resource_permission_targets,
            &permission_arguments,
            mode,
        );
    if prepared.invocation.tool_id.as_str() == crate::tools::native::fleet::MANAGE_ID
        && resource != Deny
    {
        return Ask;
    }
    crate::runtime::permission::annotated_permission(&prepared.origin, mode, resource)
}

pub(crate) async fn authorize(
    lifecycle: &crate::agent::lifecycle::AttemptLifecycle,
    view: &crate::agent::lifecycle::PreToolView<'_>,
    cancellation: &rustx_transcript::runtime::cancellation::ExecutionCancellation,
    approval: Option<Approval<'_>>,
) -> Result<Authorization, rustx_events::runtime::interaction::InteractionFailure> {
    match approval {
        Some(resume) if resume.pending() => {
            let Some(wait) = resume.bind(view.resource_permission) else {
                return Ok(Authorization::Stopped(failed_result(
                    "the invocation or target changed while awaiting approval",
                )));
            };
            match wait
                .scope(evaluate(lifecycle, view, cancellation, None))
                .await?
            {
                Authorization::Granted(Review::ModeCleared) => Ok(Authorization::Stopped(
                    failed_result("pending approval requires a fresh human decision"),
                )),
                outcome => Ok(outcome),
            }
        }
        fresh => evaluate(lifecycle, view, cancellation, fresh).await,
    }
}

async fn evaluate(
    lifecycle: &crate::agent::lifecycle::AttemptLifecycle,
    view: &crate::agent::lifecycle::PreToolView<'_>,
    cancellation: &rustx_transcript::runtime::cancellation::ExecutionCancellation,
    approval: Option<Approval<'_>>,
) -> Result<Authorization, rustx_events::runtime::interaction::InteractionFailure> {
    use crate::agent::lifecycle::PreToolDecision;
    use rustx_events::runtime::interaction::{
        ApprovalDecision, InteractionOutcome, InteractionResponse,
    };
    let cancelled = || terminal(cancellation.native_status(ToolCancellationPhase::BeforeStart));
    if cancellation.is_cancelled() {
        return Ok(Authorization::Stopped(cancelled()));
    }
    let policy = lifecycle.pre_tool_policy();
    // Await evaluate to completion so Automatic Review can cancel and settle
    // its Auxiliary worker before this future returns Cancelled. Racing the
    // signal here would drop the review join and orphan conversation-general
    // capacity while a sibling already started.
    let raw = policy.evaluate(view, cancellation).await;
    if cancellation.is_cancelled() {
        return Ok(Authorization::Stopped(cancelled()));
    }
    let decision = raw.unwrap_or_else(|error| PreToolDecision::Deny {
        reason: format!("pre-tool policy failed closed: {}", error.message),
    });
    let reason = match decision {
        PreToolDecision::Allow => return Ok(Authorization::Granted(Review::ModeCleared)),
        PreToolDecision::Deny { reason } => reason,
        PreToolDecision::Ask { reason } => {
            let request = lifecycle.request_approval(
                view.execution.clone(),
                view.approval_facts(lifecycle.approval_mode(), reason),
                cancellation.clone(),
            );
            let response = match approval {
                Some(fresh) => {
                    fresh
                        .bind(view.resource_permission)
                        .expect("new question")
                        .scope(request)
                        .await
                }
                None => request.await,
            };
            if cancellation.is_cancelled() {
                return Ok(Authorization::Stopped(cancelled()));
            }
            match response {
                Ok(InteractionOutcome::DeadlineExpired { .. }) => {
                    return Ok(Authorization::Stopped(terminal(
                        ToolExecutionStatus::TimedOut,
                    )));
                }
                Ok(InteractionOutcome::Responded {
                    response:
                        InteractionResponse::Approval {
                            decision: ApprovalDecision::Allow,
                        },
                }) => return Ok(Authorization::Granted(Review::HumanApproved)),
                Ok(InteractionOutcome::Responded {
                    response:
                        InteractionResponse::Approval {
                            decision: ApprovalDecision::Deny { reason },
                        },
                }) => reason,
                Ok(InteractionOutcome::Responded { .. }) => {
                    "approval interaction returned a mismatched response".into()
                }
                Ok(InteractionOutcome::Cancelled { reason }) => {
                    return Ok(Authorization::Stopped(terminal(
                        ToolExecutionStatus::Cancelled {
                            reason,
                            phase: ToolCancellationPhase::BeforeStart,
                        },
                    )));
                }
                Err(failure) if failure.is_unavailable() => {
                    "interaction provider unavailable; approval failed closed".into()
                }
                Err(failure) => return Err(failure),
            }
        }
    };
    Ok(Authorization::Stopped(terminal(
        ToolExecutionStatus::Denied { reason },
    )))
}

pub(crate) struct ForegroundInvocation<'a> {
    pub clock: &'a dyn MonotonicClock,
    pub policy: ToolExecutionDeadlinePolicy,
    pub registration: rustx_transcript::tools::deadline::ForegroundPolicy,
    pub handoff: Option<&'a ForegroundHandoff>,
    pub on_control_failure: Option<&'a (dyn Fn(&str) + Send + Sync)>,
    #[cfg(test)]
    pub deadline_armed: Option<&'a (dyn Fn(u64) + Send + Sync)>,
    #[cfg(test)]
    pub cancellation_won: Option<&'a (dyn Fn() + Send + Sync)>,
    #[cfg(test)]
    pub completion_won: Option<&'a (dyn Fn() + Send + Sync)>,
}

use crate::tools::executor::{ToolExecutionContext, ToolExecutor};
use rustx_host::tools::{
    ForegroundHandoff, ForegroundRun, InvocationOutcome, NativeChildScope, terminal,
};
use rustx_transcript::runtime::monotonic::MonotonicClock;
use rustx_transcript::tools::deadline::{ToolExecutionDeadlinePolicy, ToolProgressCapability};
use rustx_transcript::tools::types::{
    ToolCancellationPhase, ToolExecutionResult, ToolExecutionStatus, ToolInvocation,
};
impl ForegroundInvocation<'_> {
    pub(crate) async fn execute(
        &self,
        executor: &dyn ToolExecutor,
        invocation: ToolInvocation,
        progress_capability: ToolProgressCapability,
        context: ToolExecutionContext<'_>,
    ) -> InvocationOutcome {
        let code_control = context.code_mode.map(|code| code.control_failure);
        let programmatic = context.programmatic_output;
        let descendants = context
            .native
            .as_ref()
            .map(|services| services.descendants.clone());

        let run = ForegroundRun::arm(
            self.clock,
            self.policy,
            self.registration,
            self.handoff,
            self.on_control_failure,
            progress_capability,
            context.progress,
            context.cancellation.clone(),
            context.code_mode.is_some(),
        );
        #[cfg(test)]
        let run = run.with_observers(
            self.deadline_armed,
            self.cancellation_won,
            self.completion_won,
        );
        let context = context.reborrow(run.cancellation(), run.progress());
        let handle = crate::tools::executor::start_tool_execution(executor, invocation, context);
        run.settle(handle, descendants, || {
            code_control
                .and_then(std::sync::OnceLock::get)
                .or_else(|| {
                    programmatic.and_then(programmatic::ProgrammaticOutput::terminality_failure)
                })
                .cloned()
        })
        .await
    }
}

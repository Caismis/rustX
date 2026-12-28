use std::sync::Mutex;

use serde_json::Value;

use crate::runtime::cancellation::ExecutionCancellation;
use crate::tools::deadline::ToolSettlementCertainty;
use crate::tools::environment::ToolEnvironment;
use crate::tools::executor::{
    PreflightOutcome, ProgressReporter, ToolExecutionContext, ToolRegistration,
};
use crate::tools::output::BoundedStdoutCapture;
use crate::tools::types::{
    ToolCancellationPhase, ToolDefinition, ToolExecutionResult, ToolExecutionStatus,
    ToolInvocationId, ToolProgress,
};

use super::{
    AgentBash, Authorization, ForegroundInvocation, NativeInvocationFact, NativeInvocationServices,
    ProgrammaticOutput, authorize, terminal,
};

pub(crate) struct NativeInvocationScope<'a> {
    pub(super) services: &'a NativeInvocationServices,
    registrations: &'a [ToolRegistration],
    workflow_resources: Option<&'a crate::tools::executor::ToolRegistry>,
    pub(super) environment: &'a ToolEnvironment,
    pub(super) cancellation: &'a ExecutionCancellation,
}

impl<'a> NativeInvocationScope<'a> {
    pub(crate) fn new(
        services: &'a NativeInvocationServices,
        registrations: &'a [ToolRegistration],
        environment: &'a ToolEnvironment,
        cancellation: &'a ExecutionCancellation,
    ) -> Self {
        Self {
            services,
            registrations,
            workflow_resources: None,
            environment,
            cancellation,
        }
    }

    pub(crate) fn with_workflow_resources(
        mut self,
        registry: &'a crate::tools::executor::ToolRegistry,
    ) -> Self {
        self.workflow_resources = Some(registry);
        self
    }

    pub(super) fn resolve(
        &self,
        tool: &ToolDefinition,
    ) -> Result<&'a ToolRegistration, LeafInvocationError> {
        self.registrations
            .iter()
            .find(|entry| entry.definition.id == tool.id && entry.definition == *tool)
            .ok_or_else(|| {
                LeafInvocationError::Unavailable(
                    "frozen capability identity changed or disappeared".into(),
                )
            })
    }
}

#[derive(Debug)]
pub(crate) enum LeafInvocationError {
    Unavailable(String),
    Rejected(String),
    Control(InvocationControlFailure),
}

#[derive(Debug)]
pub(crate) enum InvocationControlFailure {
    Authority(String),
    TerminalityUnproven(String),
}

pub(crate) struct SettledLeaf {
    pub result: ToolExecutionResult,
    pub settlement: ToolSettlementCertainty,
}

pub(crate) enum LeafInvocationEvent {
    Fact(NativeInvocationFact),
    Authorizing,
}

pub(crate) enum FixedLeafArguments {
    Native(Value),
    WorkflowCode(Value),
}

#[derive(Clone)]
pub(crate) struct WorkflowBashIo<'a> {
    pub(crate) stdout: BoundedStdoutCapture,
    pub(crate) stdin: Option<&'a Value>,
}

#[derive(Default)]
pub(super) struct LeafExecutionOptions<'a> {
    pub(super) parent: Option<(&'a ToolExecutionContext<'a>, super::Review)>,
    pub(super) code_review: Option<&'a Value>,
    pub(super) stdout: Option<BoundedStdoutCapture>,
    pub(super) programmatic_output: Option<&'a ProgrammaticOutput>,
    pub(super) on_control_failure: Option<&'a (dyn Fn(&str) + Send + Sync)>,
    pub(super) on_outcome_unknown: Option<&'a (dyn Fn() + Send + Sync)>,
}

pub(crate) async fn invoke_fixed_leaf(
    scope: &NativeInvocationScope<'_>,
    id: ToolInvocationId,
    tool: &ToolDefinition,
    arguments: &FixedLeafArguments,
    stdout: Option<BoundedStdoutCapture>,
    observe: impl FnMut(LeafInvocationEvent) -> Result<(), InvocationControlFailure>,
) -> Result<SettledLeaf, LeafInvocationError> {
    let runner;
    let (business, code_review) = match arguments {
        FixedLeafArguments::Native(value) => {
            // Fixed leaves resolve against the complete native registration.
            // Its normalizer validates values but also accepts direct Bash's
            // optional timeout and background inputs.
            if tool.origin == crate::tools::types::ToolOrigin::Builtin
                && tool.name == crate::tools::native::BASH_TOOL_NAME
            {
                if value.get("timeout_seconds").is_none() {
                    return Err(LeafInvocationError::Rejected(
                        "Fixed Bash requires timeout_seconds".into(),
                    ));
                }
                if let Some(key) = crate::tools::native::BACKGROUND_FIELDS
                    .into_iter()
                    .find(|key| value.get(key).is_some())
                {
                    return Err(LeafInvocationError::Rejected(format!(
                        "Fixed Bash does not accept {key}"
                    )));
                }
            }
            (value, None)
        }
        FixedLeafArguments::WorkflowCode(review) => {
            if !matches!(id, ToolInvocationId::Workflow { .. })
                || tool.origin != crate::tools::types::ToolOrigin::Builtin
                || tool.name != crate::tools::native::BASH_TOOL_NAME
                || !stdout.as_ref().is_some_and(|capture| {
                    capture.format == crate::tools::output::stdout::StdoutFormat::Code
                })
                || !review["stdin"].is_object()
            {
                return Err(LeafInvocationError::Unavailable(
                    "invalid Workflow Code binding".into(),
                ));
            }
            runner = serde_json::json!({"command": review["command"]});
            (&runner, Some(review))
        }
    };
    invoke(
        scope,
        id,
        scope.resolve(tool)?,
        business,
        LeafExecutionOptions {
            code_review,
            stdout,
            ..Default::default()
        },
        observe,
    )
    .await
}

async fn authorize_proposal(
    services: &NativeInvocationServices,
    view: crate::agent::PreToolView<'_>,
    cancellation: &ExecutionCancellation,
    parent: Option<&ToolExecutionContext<'_>>,
    executor: &mut std::sync::Arc<dyn crate::tools::executor::ToolExecutor>,
) -> Result<Authorization, crate::runtime::interaction::InteractionFailure> {
    use crate::local_runtime::session_runtime_manager::SpawnReview;
    use crate::runtime::permission::ResourcePermissionValue;
    use crate::tools::native::fleet::{ReviewedProposal, SPAWN_ID};
    use crate::tools::native::support::{failed_result, success_json};
    let lifecycle = &services.lifecycle;
    let Some(fleet) = parent
        .and_then(|p| p.code_mode)
        .and_then(|code| code.capability.snapshot().collaboration.as_ref())
        .and_then(crate::capabilities::Collaboration::fleet)
        .filter(|tools| tools.current())
    else {
        return Ok(Authorization::Stopped(failed_result(
            "Missing active Fleet membership",
        )));
    };
    if cancellation.is_cancelled()
        || view.resource_permission == ResourcePermissionValue::Deny
        || lifecycle
            .pre_tool_policy()
            .deterministic_denial(&view)
            .is_some()
    {
        return authorize(lifecycle, &view, cancellation).await;
    }
    let mut proposal = view.arguments.clone();
    let mut reviewed = view;
    let decision = if reviewed.tool_id.as_str() == SPAWN_ID {
        let creator_mode = lifecycle.approval_mode();
        match fleet.review_spawn(&proposal, creator_mode).await {
            Ok(SpawnReview::Committed(prior)) => {
                return Ok(Authorization::Stopped(success_json(prior)));
            }
            Err(error) => return Ok(Authorization::Stopped(failed_result(&error))),
            Ok(SpawnReview::Pending { review, required }) => {
                proposal["review"] = review.clone();
                if required {
                    reviewed.require_human_approval();
                }
                ReviewedProposal::Spawn {
                    creator_mode,
                    review,
                }
            }
        }
    } else {
        match fleet.review(&mut proposal) {
            Ok(None) => {
                reviewed.require_human_approval();
                ReviewedProposal::Manage
            }
            Ok(Some(prior)) => return Ok(Authorization::Stopped(success_json(prior))),
            Err(error) => return Ok(Authorization::Stopped(failed_result(&error))),
        }
    };
    reviewed.arguments = &proposal;
    let outcome = authorize(lifecycle, &reviewed, cancellation).await?;
    if let Authorization::Granted(review) = &outcome {
        if reviewed.resource_permission == ResourcePermissionValue::Ask
            && *review != super::Review::HumanApproved
        {
            return Ok(Authorization::Stopped(failed_result(
                "Fleet proposal requires human approval",
            )));
        }
        *executor = fleet.for_proposal(decision);
    }
    Ok(outcome)
}

#[allow(clippy::too_many_lines)]
pub(super) async fn invoke(
    scope: &NativeInvocationScope<'_>,
    id: ToolInvocationId,
    registration: &ToolRegistration,
    arguments: &Value,
    options: LeafExecutionOptions<'_>,
    mut observe: impl FnMut(LeafInvocationEvent) -> Result<(), InvocationControlFailure>,
) -> Result<SettledLeaf, LeafInvocationError> {
    let services = scope.services;
    let cancellation = scope.cancellation;
    let definition = &registration.definition;
    let _owner = services.descendants.enter();
    let cancelled = || terminal(cancellation.native_status(ToolCancellationPhase::BeforeStart));
    let confirmed = |result| SettledLeaf {
        result,
        settlement: ToolSettlementCertainty::Confirmed,
    };
    if cancellation.is_cancelled() {
        let result = cancelled();
        observe(LeafInvocationEvent::Fact(NativeInvocationFact::Completed {
            status: result.status.clone(),
            result: options.parent.map(|_| Box::new(result.clone())),
        }))
        .map_err(LeafInvocationError::Control)?;
        return Ok(confirmed(result));
    }
    let mut prepared = match registration
        .prepare_fixed(id, definition, arguments)
        .map_err(LeafInvocationError::Unavailable)?
    {
        PreflightOutcome::Ready(prepared) => prepared,
        PreflightOutcome::Rejected { error, .. } | PreflightOutcome::Undeclared { error } => {
            return Err(LeafInvocationError::Rejected(error));
        }
    };
    if options.code_review.is_some() && prepared.invocation.arguments != *arguments {
        return Err(LeafInvocationError::Unavailable(
            "Workflow Code runner changed during preparation".into(),
        ));
    }
    let reviewed = options
        .code_review
        .unwrap_or(&prepared.invocation.arguments);
    let mut emit = |event| observe(event).map_err(LeafInvocationError::Control);
    emit(LeafInvocationEvent::Fact(NativeInvocationFact::Prepared {
        tool_name: definition.name.clone(),
        display: None,
        arguments: options.parent.map(|_| reviewed.to_string()),
        arguments_digest: crate::events::interaction::interaction_arguments_digest(reviewed),
    }))?;
    let runtime = &services.runtime;
    prepared.mutation_target = match crate::tools::native::support::bind_invocation_mutation_target(
        &prepared.origin,
        &prepared.invocation.tool_name,
        &prepared.invocation.arguments,
        runtime.workspace(),
        runtime.tool_output(),
        runtime.artifacts(),
        cancellation,
    )
    .await
    {
        Ok(bound) => bound,
        Err(error) => {
            let result = terminal(ToolExecutionStatus::Failed { error });
            emit(LeafInvocationEvent::Fact(NativeInvocationFact::Completed {
                status: bounded_status(&result.status),
                result: options.parent.map(|_| Box::new(result.clone())),
            }))?;
            return Ok(confirmed(result));
        }
    };
    match crate::tools::native::agents::resolve_agent_target(
        &prepared,
        None,
        options.parent.and_then(|(p, _)| p.subagent.as_ref()),
    ) {
        Ok(target) => prepared.agent_target = target,
        Err(error) => {
            let result = terminal(ToolExecutionStatus::Failed { error });
            emit(LeafInvocationEvent::Fact(NativeInvocationFact::Completed {
                status: bounded_status(&result.status),
                result: options.parent.map(|_| Box::new(result.clone())),
            }))?;
            return Ok(confirmed(result));
        }
    }
    let resource_permission = super::resource_permission(
        &prepared,
        options.parent.and_then(|(p, _)| p.subagent.as_ref()),
        services.lifecycle.approval_mode(),
    );
    let view = crate::agent::PreToolView {
        script_capabilities: None,
        task: services.task.as_deref(),
        conversation_id: runtime.conversation_id(),
        execution: services.execution.clone(),
        invocation_id: &prepared.invocation.id,
        tool_id: &definition.id,
        tool_name: &definition.name,
        origin: &prepared.origin,
        mode: prepared.invocation.mode,
        arguments: prepared
            .mutation_target
            .as_ref()
            .and_then(|target| target.review.as_ref())
            .unwrap_or(reviewed),
        audit_arguments: reviewed,
        elevation_reason: prepared.elevation_reason.as_deref(),
        workspace_root: Some(runtime.workspace().root()),
        mutation_target: prepared
            .mutation_target
            .as_ref()
            .map(crate::tools::native::support::BoundMutationTarget::path),
        resource_permission,
    };
    let mut executor = registration.executor.clone();
    let authorization = match emit(LeafInvocationEvent::Authorizing) {
        Ok(())
            if matches!(
                definition.id.as_str(),
                crate::tools::native::fleet::MANAGE_ID | crate::tools::native::fleet::SPAWN_ID
            ) =>
        {
            authorize_proposal(
                services,
                view,
                cancellation,
                options.parent.map(|(parent, _)| parent),
                &mut executor,
            )
            .await
            .map_err(|error| {
                LeafInvocationError::Control(InvocationControlFailure::Authority(error.to_string()))
            })
        }
        Ok(()) if let Some((_, review)) = options.parent => {
            if review != super::Review::HumanApproved
                && let Some(reason) = services
                    .lifecycle
                    .pre_tool_policy()
                    .deterministic_denial(&view)
            {
                Ok(Authorization::Stopped(terminal(
                    ToolExecutionStatus::Denied { reason },
                )))
            } else {
                Ok(review.authorize_child(resource_permission))
            }
        }
        Ok(()) => authorize(&services.lifecycle, &view, cancellation)
            .await
            .map_err(|error| {
                LeafInvocationError::Control(InvocationControlFailure::Authority(error.to_string()))
            }),
        Err(error) => Err(error),
    };
    let ready = match authorization {
        Ok(Authorization::Granted(_)) => match cancellation
            .with_active(|| emit(LeafInvocationEvent::Fact(NativeInvocationFact::Started)))
        {
            Some(commit) => commit.map(|()| None),
            None => Ok(Some(cancelled())),
        },
        Ok(Authorization::Stopped(result)) => Ok(Some(result)),
        Err(error) => Err(error),
    };
    let code = options.parent.and_then(|(parent, _)| parent.code_mode);
    let settled = match ready {
        Ok(None)
            if prepared.invocation.mode == crate::tools::types::ToolInvocationMode::Background =>
        {
            let Some(code) = code.filter(|_| super::is_native_bash(&prepared)) else {
                return Err(LeafInvocationError::Unavailable(
                    "Only admitted Bash can transfer to a Job".into(),
                ));
            };
            confirmed(
                super::dispatch_bash(
                    &prepared.invocation,
                    scope.environment.clone(),
                    runtime.background(),
                    code.capability,
                    cancellation,
                )
                .await,
            )
        }
        Ok(None) => {
            let progress = NativeProgress::default();
            let mut context = if let Some((parent, _)) = options.parent {
                let mut child = parent.reborrow(cancellation.clone(), &progress);
                child.code_mode = None;
                child.native = registration.foreground().is_composite().then(|| {
                    std::sync::Arc::new(NativeInvocationServices {
                        descendants: super::NativeChildScope::default(),
                        ..services.clone()
                    })
                });
                child
            } else {
                ToolExecutionContext::new(
                    runtime.conversation_id(),
                    None,
                    cancellation.clone(),
                    runtime.workspace(),
                    &progress,
                    runtime.artifacts(),
                    runtime.tool_output(),
                    scope.environment,
                )
            };
            context.stdout_capture = options.stdout.map(|stdout| WorkflowBashIo {
                stdout,
                stdin: options.code_review.map(|review| &review["stdin"]),
            });
            let bash = code
                .filter(|_| super::is_native_bash(&prepared))
                .map(|code| {
                    AgentBash::prepare(&prepared.invocation, runtime.background(), code.capability)
                });
            let policy = if super::is_native_bash(&prepared) && options.code_review.is_none() {
                services
                    .leaf_policy
                    .for_command(super::command_budget(&prepared.invocation))
            } else {
                services.leaf_policy
            };
            context.bound_agent = prepared.agent_target.clone();
            context.bound_mutation = prepared.mutation_target;
            context.registered_origin = Some(&prepared.origin);
            context.programmatic_output = options.programmatic_output;
            context.mcp_app_resources = code
                .map(|code| code.capability.snapshot().script_registry().as_ref())
                .or(scope.workflow_resources)
                .is_some_and(|registry| {
                    registry
                        .permits_app_resource(&prepared.origin, services.lifecycle.approval_mode())
                });
            if let Some(owner) = services.lifecycle.native_interaction_coordinator() {
                context = context.with_questionnaire_requester(
                    crate::runtime::interaction::QuestionnaireRequester::for_execution(
                        owner,
                        services.execution.clone(),
                        cancellation.clone(),
                    ),
                );
            }
            let driver = ForegroundInvocation {
                clock: &*services.clock,
                policy,
                registration: registration.foreground(),
                handoff: None,
                on_control_failure: options.on_control_failure,
                #[cfg(test)]
                deadline_armed: None,
                #[cfg(test)]
                cancellation_won: None,
                #[cfg(test)]
                completion_won: None,
            };
            let outcome = driver
                .execute(
                    bash.as_ref().map_or(&*executor, |executor| {
                        executor as &dyn crate::tools::executor::ToolExecutor
                    }),
                    prepared.invocation,
                    prepared.progress_capability,
                    context,
                )
                .await;
            if matches!(
                outcome.result.status,
                ToolExecutionStatus::OutcomeUnknown { .. }
            ) && let Some(stop) = options.on_outcome_unknown
            {
                stop();
            }
            for progress in progress.0.into_inner().expect("progress buffer") {
                emit(LeafInvocationEvent::Fact(NativeInvocationFact::Progress {
                    progress,
                }))?;
            }
            for fact in outcome.facts {
                emit(LeafInvocationEvent::Fact(NativeInvocationFact::Lifecycle {
                    fact,
                }))?;
            }
            if let Some(reason) = outcome.control_failure {
                return Err(LeafInvocationError::Control(
                    InvocationControlFailure::TerminalityUnproven(reason),
                ));
            }
            SettledLeaf {
                result: outcome.result,
                settlement: outcome
                    .physical_settlement
                    .unwrap_or(ToolSettlementCertainty::Confirmed),
            }
        }
        stopped => {
            if let Some(bound) = prepared.mutation_target.take() {
                bound.abort().await;
            }
            confirmed(stopped?.expect("ready leaf was dispatched"))
        }
    };
    emit(LeafInvocationEvent::Fact(NativeInvocationFact::Completed {
        status: bounded_status(&settled.result.status),
        result: options.parent.map(|_| Box::new(settled.result.clone())),
    }))?;
    Ok(settled)
}

#[derive(Default)]
struct NativeProgress(Mutex<Vec<ToolProgress>>);

impl ProgressReporter for NativeProgress {
    fn report(&self, progress: ToolProgress) {
        let mut values = self.0.lock().expect("progress buffer");
        if values.len() < crate::tools::limits::MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL {
            values.push(progress);
        } else {
            *values.last_mut().expect("positive bound") = progress;
        }
    }
}

fn bounded_status(status: &ToolExecutionStatus) -> ToolExecutionStatus {
    use crate::tools::limits::bounded_text_preview;
    let bound = |s: &str| bounded_text_preview(s.as_bytes(), 4096).0;
    match status {
        ToolExecutionStatus::Failed { error } => ToolExecutionStatus::Failed {
            error: bound(error),
        },
        ToolExecutionStatus::Denied { reason } => ToolExecutionStatus::Denied {
            reason: bound(reason),
        },
        ToolExecutionStatus::OutcomeUnknown { detail } => ToolExecutionStatus::OutcomeUnknown {
            detail: bound(detail),
        },
        status => status.clone(),
    }
}

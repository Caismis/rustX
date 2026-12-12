//! Admission and settlement of one fixed foreground leaf.

use std::sync::Mutex;

use serde_json::Value;

use crate::runtime::cancellation::ExecutionCancellation;
use crate::tools::deadline::{ForegroundPolicy, ToolSettlementCertainty};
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
    ForegroundInvocation, NativeInvocationFact, NativeInvocationServices, ProgrammaticOutput,
    authorize, terminal,
};

/// The exact leaf registrations and execution authority granted to one caller.
pub(crate) struct NativeInvocationScope<'a> {
    pub(super) services: &'a NativeInvocationServices,
    registrations: &'a [ToolRegistration],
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
            environment,
            cancellation,
        }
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

/// Only the Workflow compiler can request the Code transport. A field in a
/// normal Tool's JSON must still pass the original model-facing schema.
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
    pub(super) code_review: Option<&'a Value>,
    pub(super) stdout: Option<BoundedStdoutCapture>,
    pub(super) programmatic_output: Option<&'a ProgrammaticOutput>,
    /// The program owner must close admission as soon as a local guard fails.
    /// The leaf then keeps driving its original settlement plane with capacity held.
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
        FixedLeafArguments::Native(value) => (value, None),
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

#[allow(clippy::too_many_lines)] // The preparation, authorization and execution frontiers are linear.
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
    // Even a queued call may not prepare or authorize after its owner closes.
    if cancellation.is_cancelled() {
        let result = cancelled();
        observe(LeafInvocationEvent::Fact(NativeInvocationFact::Completed {
            status: result.status.clone(),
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
    // The exact same frozen object supplies permission, human approval,
    // durable audit identity and, only after authorization, the stdin bytes.
    let reviewed = options
        .code_review
        .unwrap_or(&prepared.invocation.arguments);
    let mut emit = |event| observe(event).map_err(LeafInvocationError::Control);
    emit(LeafInvocationEvent::Fact(NativeInvocationFact::Prepared {
        tool_name: definition.name.clone(),
        display: None,
        arguments_digest: crate::events::interaction::interaction_arguments_digest(reviewed),
    }))?;
    let runtime = &services.runtime;
    prepared.mutation_target = match crate::tools::native::support::bind_invocation_mutation_target(
        &prepared.origin,
        &prepared.invocation.tool_name,
        &prepared.invocation.arguments,
        runtime.workspace(),
        runtime.tool_output(),
        cancellation,
    )
    .await
    {
        Ok(bound) => bound,
        Err(error) => return Ok(confirmed(terminal(ToolExecutionStatus::Failed { error }))),
    };
    let resource_permission = crate::runtime::permission::effective_invocation_resource_permission(
        prepared.resource_permissions,
        &prepared.resource_permission_targets,
        reviewed,
        services.lifecycle.approval_mode(),
    );
    let view = crate::agent::PreToolView {
        task: services.task.as_deref(),
        conversation_id: runtime.conversation_id(),
        execution: services.execution.clone(),
        invocation_id: &prepared.invocation.id,
        tool_id: &definition.id,
        tool_name: &definition.name,
        origin: &prepared.origin,
        mode: prepared.invocation.mode,
        arguments: reviewed,
        audit_arguments: reviewed,
        elevation_reason: prepared.elevation_reason.as_deref(),
        workspace_root: Some(runtime.workspace().root()),
        mutation_target: prepared
            .mutation_target
            .as_ref()
            .map(crate::tools::native::support::BoundMutationTarget::path),
        resource_permission,
    };
    let authorization = match emit(LeafInvocationEvent::Authorizing) {
        Ok(()) => authorize(&services.lifecycle, &view, cancellation)
            .await
            .map_err(|error| {
                LeafInvocationError::Control(InvocationControlFailure::Authority(error.to_string()))
            }),
        Err(error) => Err(error),
    };
    let ready = match authorization {
        Ok(None) => match cancellation
            .with_active(|| emit(LeafInvocationEvent::Fact(NativeInvocationFact::Started)))
        {
            Some(commit) => commit.map(|()| None),
            None => Ok(Some(cancelled())),
        },
        other => other,
    };
    let settled = match ready {
        Ok(None) => {
            let progress = NativeProgress::default();
            let mut context = ToolExecutionContext::new(
                runtime.conversation_id(),
                None,
                cancellation.clone(),
                runtime.workspace(),
                &progress,
                runtime.artifacts(),
                runtime.tool_output(),
                scope.environment,
            );
            context.stdout_capture = options.stdout.map(|stdout| WorkflowBashIo {
                stdout,
                stdin: options.code_review.map(|review| &review["stdin"]),
            });
            context.bound_mutation = prepared.mutation_target;
            context.registered_origin = Some(&prepared.origin);
            context.programmatic_output = options.programmatic_output;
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
                policy: services.leaf_policy,
                registration: ForegroundPolicy::Leaf,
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
                    &*registration.executor,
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
                settlement: outcome.physical_settlement.expect("leaf has no handoff"),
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

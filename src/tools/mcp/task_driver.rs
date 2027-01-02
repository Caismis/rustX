use std::time::Instant;

use rmcp::model::{
    CancelTaskParams, CancelTaskRequest, ClientRequest, GetTaskParams, GetTaskRequest,
    UpdateTaskParams, UpdateTaskRequest,
};

use super::invocation::{McpCallOutcome, McpProtocolContext};
use rustx_transcript::tools::types::{ToolExecutionResult, ToolExecutionStatus};

use super::invocation::McpCallIdentity;
use super::outcome::{McpPhysicalOutcome, McpResponseOutcome, is_transport_loss};
use super::request::McpRequestOwnership;
use super::result::{failed_mcp, mcp_empty_terminal};
use super::runtime::McpServerRuntime;
#[cfg(test)]
use super::test_sync;
use super::{bound_error, dispatch, mrtr, tasks};

impl McpServerRuntime {
    /// Drives one already-materialized remote MCP task to **exactly one**
    /// terminal rustX `ToolExecutionResult` (Issue #243).
    ///
    /// # The finite state machine
    ///
    /// ```text
    ///                  CreateTaskResult (from tools/call)
    ///                             |
    ///                             v
    ///                     RemoteTaskActive
    ///                             |
    ///          +------------------+------------------+---------------+
    ///          |                  |                  |               |
    ///      tasks/get          tasks/get          tasks/get     cancellation /
    ///      -> working      -> input_required   -> completed     deadline
    ///          |                  |             / failed /          |
    ///          |                  v             / cancelled         v
    ///          |          one runtime-owned          |        no further poll
    ///          |          Questionnaire              |        or update;
    ///          |                  |                  |        cooperative
    ///          |                  v                  |        tasks/cancel
    ///          |            tasks/update             |              |
    ///          |                  |                  v              v
    ///          +--- bounded, cancellation-aware      exactly one terminal
    ///               wait, then tasks/get ---+        ToolExecutionResult
    /// ```
    ///
    /// There is **no `tools/call` here**: the invocation left the round loop
    /// behind when the task was created, so the original call is never
    /// replayed and no second task identity can appear.
    ///
    /// # The poll loop has no task of its own
    ///
    /// Every await below belongs to the operation future of the owning
    /// [`ToolExecutionHandle`](rustx_host::tools::ToolExecutionHandle):
    /// nothing is spawned, nothing is detached, and no timer outlives the
    /// invocation. Termination is the existing contract's — the invocation's
    /// cancellation signal and the generic Issue #204 deadline — which is why
    /// `ttlMs` is read as the server's retention metadata and never as a
    /// second local deadline.
    pub(super) async fn drive_remote_task(
        &self,
        created: rmcp::model::CreateTaskResult,
        identity: Option<&McpCallIdentity<'_>>,
        context: &dyn McpProtocolContext,
        generation: u64,
        started: Instant,
    ) -> McpCallOutcome {
        if !self.server_tasks {
            return McpCallOutcome::Terminal(self.task_outcome_unknown(
                &created.task.task_id,
                "the MCP server answered tools/call with a task result without advertising the \
                 io.modelcontextprotocol/tasks extension",
                started,
                generation,
            ));
        }
        let mut task = match tasks::RemoteTask::create(&self.credentials, &created) {
            Ok(task) => task,
            Err(violation) => {
                return McpCallOutcome::Terminal(self.task_outcome_unknown(
                    &created.task.task_id,
                    &violation.diagnostic,
                    started,
                    generation,
                ));
            }
        };
        drop(created);
        let failure = loop {
            if !wait_before_next_poll(task.poll_interval(), context).await {
                break TaskDriveFailure::Cancelled(
                    "the rustX execution was cancelled while waiting to poll the MCP task"
                        .to_owned(),
                );
            }
            let observation = match self
                .observe_remote_task(&mut task, context, generation)
                .await
            {
                Ok(observation) => observation,
                Err(failure) => break failure,
            };
            match observation {
                tasks::RemoteTaskObservation::Completed(result) => {
                    return McpCallOutcome::Returned(result);
                }
                tasks::RemoteTaskObservation::Failed(error) => {
                    return McpCallOutcome::Terminal(failed_mcp(
                        &format!(
                            "the MCP task failed ({}): {}",
                            self.generation_tag(generation),
                            bound_error(
                                &super::diagnostics::protocol_error(*error, &self.credentials)
                                    .to_string()
                            )
                        ),
                        started,
                    ));
                }
                tasks::RemoteTaskObservation::Cancelled => {
                    return McpCallOutcome::Terminal(failed_mcp(
                        &format!(
                            "the MCP server cancelled the task and it produced no result ({})",
                            self.generation_tag(generation)
                        ),
                        started,
                    ));
                }
                tasks::RemoteTaskObservation::InputRequired(requests) => {
                    let Some(identity) = identity else {
                        break TaskDriveFailure::AbandonAddressable(
                            "hook MCP task requested interaction".into(),
                        );
                    };
                    if let Err(failure) = self
                        .answer_task_input(&mut task, &requests, identity, context, generation)
                        .await
                    {
                        break failure;
                    }
                }
                tasks::RemoteTaskObservation::Working => {}
            }
        };
        McpCallOutcome::Terminal(match failure {
            TaskDriveFailure::Unreachable(detail) => {
                self.task_outcome_unknown(task.task_id(), &detail, started, generation)
            }
            TaskDriveFailure::AbandonAddressable(detail) | TaskDriveFailure::Cancelled(detail) => {
                self.abandon_active_task(task.task_id(), &detail, context, started, generation)
                    .await
            }
        })
    }

    async fn observe_remote_task(
        &self,
        task: &mut tasks::RemoteTask,
        context: &dyn McpProtocolContext,
        generation: u64,
    ) -> Result<tasks::RemoteTaskObservation, TaskDriveFailure> {
        let snapshot = match self.poll_remote_task(task, context, generation).await {
            McpTaskAnswer::Answered(snapshot) => snapshot,
            McpTaskAnswer::Malformed(detail) => {
                return Err(TaskDriveFailure::AbandonAddressable(detail));
            }
            McpTaskAnswer::Cancelled(detail) => {
                return Err(TaskDriveFailure::Cancelled(format!(
                    "{detail}; last observed status {}",
                    task.status()
                )));
            }
            McpTaskAnswer::Unknown(detail) => {
                return Err(TaskDriveFailure::Unreachable(format!(
                    "{detail}; last observed status {}",
                    task.status()
                )));
            }
        };
        task.observe(&self.credentials, &snapshot)
            .map_err(|violation| TaskDriveFailure::AbandonAddressable(violation.diagnostic))
    }

    async fn poll_remote_task(
        &self,
        task: &tasks::RemoteTask,
        context: &dyn McpProtocolContext,
        generation: u64,
    ) -> McpTaskAnswer<rmcp::model::GetTaskResult> {
        let request = ClientRequest::GetTaskRequest(GetTaskRequest::new(GetTaskParams::new(
            task.task_id().to_owned(),
        )));
        self.dispatch_task_request(
            dispatch::GET_TASK_METHOD,
            task.task_id(),
            request,
            McpRequestOwnership::task_control(),
            context,
            generation,
        )
        .await
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one task input round's whole settlement contract stays in one place"
    )]
    async fn answer_task_input(
        &self,
        task: &mut tasks::RemoteTask,
        requests: &rmcp::model::InputRequests,
        identity: &McpCallIdentity<'_>,
        context: &dyn McpProtocolContext,
        generation: u64,
    ) -> Result<(), TaskDriveFailure> {
        use rustx_events::runtime::interaction::{
            InteractionFailure, InteractionOutcome, InteractionResponse,
        };

        let task_id = task.task_id().to_owned();
        let unsupported =
            |diagnostic: &str| TaskDriveFailure::AbandonAddressable(diagnostic.to_owned());
        if context.cancellation().is_cancelled() {
            return Err(TaskDriveFailure::Cancelled(
                "the rustX execution was cancelled before the MCP task interaction was published"
                    .to_owned(),
            ));
        }
        let plan = match mrtr::plan_round(&self.credentials, Some(requests)) {
            Ok(Some(plan)) => plan,
            Ok(None) => {
                return Err(unsupported(
                    "the MCP task reported input_required with nothing to ask",
                ));
            }
            Err(error) => return Err(unsupported(&error.diagnostic)),
        };
        let Some(requester) = context.questionnaire_requester() else {
            return Err(unsupported(
                "the MCP task asked for user input, but this execution has no runtime-owned \
                 interaction authority: rustX advertises MCP elicitation only for invocations \
                 that can settle it",
            ));
        };
        let Some(requester_identity) = identity.requester(&self.server_id) else {
            return Err(unsupported(
                "the MCP invocation has no registry-resolved tool origin",
            ));
        };
        let facts = crate::runtime::interaction::QuestionnaireFacts {
            invocation_id: identity.invocation_id.clone(),
            requester: requester_identity,
            questionnaire: plan.questionnaire().clone(),
        };
        let response = match requester.request_questionnaire(facts).await {
            Ok(InteractionOutcome::Responded {
                response: InteractionResponse::Questionnaire { response },
            }) => response,
            Ok(InteractionOutcome::Responded { response: _ }) => {
                return Err(unsupported(
                    "the MCP elicitation interaction settled with a response of another kind",
                ));
            }
            Ok(InteractionOutcome::Cancelled { reason }) => {
                return Err(TaskDriveFailure::Cancelled(format!(
                    "the MCP task interaction was cancelled ({reason:?})"
                )));
            }
            Ok(InteractionOutcome::DeadlineExpired { kind: _ }) => {
                return Err(TaskDriveFailure::Cancelled(
                    "the execution deadline expired while the MCP task interaction was pending"
                        .to_owned(),
                ));
            }
            Err(failure) => {
                let detail = if failure == InteractionFailure::Unavailable {
                    format!(
                        "the MCP task asked for user input and {failure}, so the call cannot \
                         continue"
                    )
                } else {
                    format!("the MCP elicitation interaction failed: {failure}")
                };
                return Err(unsupported(&detail));
            }
        };
        let input_responses = match plan.responses(&self.credentials, &response) {
            Ok(responses) => responses,
            Err(error) => return Err(unsupported(&error)),
        };
        task.record_answered(requests);
        let request = ClientRequest::UpdateTaskRequest(UpdateTaskRequest::new(
            UpdateTaskParams::new(task_id.clone(), input_responses),
        ));
        match self
            .dispatch_task_request::<rmcp::model::TaskAckResult>(
                dispatch::UPDATE_TASK_METHOD,
                &task_id,
                request,
                McpRequestOwnership::task_control(),
                context,
                generation,
            )
            .await
        {
            McpTaskAnswer::Answered(_) => Ok(()),
            McpTaskAnswer::Cancelled(detail) => Err(TaskDriveFailure::Cancelled(detail)),
            McpTaskAnswer::Malformed(detail) => Err(unsupported(&detail)),
            McpTaskAnswer::Unknown(detail) => Err(TaskDriveFailure::Unreachable(detail)),
        }
    }

    async fn dispatch_task_request<T: tasks::TaskResponse>(
        &self,
        method: &'static str,
        task_id: &str,
        request: ClientRequest,
        ownership: McpRequestOwnership<'_>,
        context: &dyn McpProtocolContext,
        generation: u64,
    ) -> McpTaskAnswer<T> {
        #[cfg(test)]
        test_sync::park_before_task_request(self.server_id.as_str(), method, task_id).await;
        #[cfg(not(test))]
        let _ = task_id;
        let started = Instant::now();
        match self
            .dispatch_owned_request(request, ownership, context, generation, started)
            .await
        {
            McpPhysicalOutcome::RefusedByCancellation { reason } => {
                McpTaskAnswer::Cancelled(format!(
                    "{method} was not dispatched because the rustX execution was cancelled ({reason:?})"
                ))
            }
            McpPhysicalOutcome::Refused { detail, .. } => {
                McpTaskAnswer::Unknown(format!("{method} was refused before dispatch: {detail}"))
            }
            McpPhysicalOutcome::Observed {
                response,
                cancellation_won,
                terminated_local_request,
            } => match response {
                McpResponseOutcome::Answered(answered) => match *answered {
                    Ok(result) => match T::decode(result) {
                        Ok(result) => McpTaskAnswer::Answered(result),
                        Err(detail) => McpTaskAnswer::Malformed(format!(
                            "{method}: malformed response: {detail}"
                        )),
                    },
                    Err(rmcp::service::ServiceError::McpError(error)) => {
                        McpTaskAnswer::Malformed(format!(
                            "{method} was answered with a protocol error: {}",
                            bound_error(
                                &super::diagnostics::protocol_error(error, &self.credentials)
                                    .to_string()
                            )
                        ))
                    }
                    Err(error) => {
                        let detail = format!(
                            "{method} produced no correlated remote response: {}",
                            super::diagnostics::service_error(&error, &self.credentials)
                        );
                        if is_transport_loss(&error) && !terminated_local_request {
                            self.note_transport_loss(&detail);
                            McpTaskAnswer::Unknown(detail)
                        } else if cancellation_won {
                            McpTaskAnswer::Cancelled(detail)
                        } else {
                            McpTaskAnswer::Malformed(detail)
                        }
                    }
                },
                McpResponseOutcome::ChannelEnded => {
                    let detail = format!("the MCP transport closed during {method}");
                    if cancellation_won {
                        McpTaskAnswer::Cancelled(detail)
                    } else {
                        self.note_transport_loss(&detail);
                        McpTaskAnswer::Unknown(detail)
                    }
                }
            },
            McpPhysicalOutcome::CancelledPostFrontier { .. } => McpTaskAnswer::Cancelled(format!(
                "the rustX execution was cancelled while {method} was in flight"
            )),
        }
    }

    async fn abandon_active_task(
        &self,
        task_id: &str,
        detail: &str,
        context: &dyn McpProtocolContext,
        started: Instant,
        generation: u64,
    ) -> ToolExecutionResult {
        if !self.server_tasks {
            return self.task_outcome_unknown(
                task_id,
                &format!("{detail}; no tasks/cancel: Tasks was not negotiated"),
                started,
                generation,
            );
        }
        if let Some(reason) = self.unusable_reason() {
            return self.task_outcome_unknown(
                task_id,
                &format!("{detail}; no tasks/cancel: {reason}"),
                started,
                generation,
            );
        }
        let request = ClientRequest::CancelTaskRequest(CancelTaskRequest::new(
            CancelTaskParams::new(task_id.to_owned()),
        ));
        // Exactly one cooperative cancellation per invocation, dispatched
        // through the one task-request owner so its own local HTTP
        // participant is terminated and proven released before this
        // invocation reports.
        let requested = match self
            .dispatch_task_request::<rmcp::model::TaskAckResult>(
                dispatch::CANCEL_TASK_METHOD,
                task_id,
                request,
                McpRequestOwnership::task_cancellation(),
                context,
                generation,
            )
            .await
        {
            McpTaskAnswer::Answered(_) => {
                "the server acknowledged the cooperative tasks/cancel, which does not prove the \
                 remote task stopped"
            }
            McpTaskAnswer::Cancelled(_)
            | McpTaskAnswer::Unknown(_)
            | McpTaskAnswer::Malformed(_) => {
                "the cooperative tasks/cancel produced no acknowledgement"
            }
        };
        self.task_outcome_unknown(
            task_id,
            &format!("{detail}; {requested}"),
            started,
            generation,
        )
    }

    pub(super) async fn abandon_remote_task(
        &self,
        created: rmcp::model::CreateTaskResult,
        context: &dyn McpProtocolContext,
        started: Instant,
        generation: u64,
    ) -> ToolExecutionResult {
        let detail = "the rustX execution was cancelled and the MCP server answered the same \
                      round by creating a task, which rustX will not drive";
        match tasks::RemoteTask::create(&self.credentials, &created) {
            Ok(task) => {
                self.abandon_active_task(task.task_id(), detail, context, started, generation)
                    .await
            }
            Err(violation) => self.task_outcome_unknown(
                &created.task.task_id,
                &format!("{detail}; {}", violation.diagnostic),
                started,
                generation,
            ),
        }
    }

    /// The one terminal status of an invocation whose remote task rustX
    /// cannot follow to a terminal protocol state.
    ///
    /// A materialized task **is** remote work in progress, so every outcome
    /// other than the task's own terminal state leaves the external result
    /// genuinely unknown — including a cancellation rustX itself decided.
    /// Reporting a proven `Cancelled` there would claim the server stopped,
    /// which no part of the Tasks protocol can establish.
    fn task_outcome_unknown(
        &self,
        task_id: &str,
        detail: &str,
        started: Instant,
        generation: u64,
    ) -> ToolExecutionResult {
        mcp_empty_terminal(
            ToolExecutionStatus::OutcomeUnknown {
                detail: bound_error(&format!(
                    "the MCP tool materialized remote task {} and its outcome could not be \
                     established ({}): {detail}",
                    bounded_task_id(&self.credentials.redact(task_id)),
                    self.generation_tag(generation)
                )),
            },
            started,
        )
    }
}

enum McpTaskAnswer<T> {
    Answered(T),
    Malformed(String),
    Cancelled(String),
    /// No usable correlated answer exists, and no further protocol step can
    /// establish the task's outcome.
    Unknown(String),
}

enum TaskDriveFailure {
    AbandonAddressable(String),
    Unreachable(String),
    Cancelled(String),
}

/// The cancellation-aware wait before every `tasks/get` poll.
///
/// Returns `false` when local cancellation won the wait, which is the task's
/// **poll dispatch frontier**: the next `tasks/get` is then never dispatched.
///
/// The wait is deliberately a plain `select!` on this invocation's own
/// cancellation signal and one timer owned by this stack frame. Nothing is
/// spawned, nothing is detached, and the timer cannot outlive the operation
/// future — a server's `pollIntervalMs` can therefore never defeat local
/// cancellation, however large it is.
async fn wait_before_next_poll(
    interval: std::time::Duration,
    context: &dyn McpProtocolContext,
) -> bool {
    tokio::select! {
        biased;
        () = context.cancellation().cancelled() => false,
        () = async {
            match tokio::time::Instant::now().checked_add(interval) {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        } => true,
    }
}

fn bounded_task_id(task_id: &str) -> String {
    const LIMIT: usize = 64;
    if task_id.chars().count() <= LIMIT {
        return format!("{task_id:?}");
    }
    format!("{:?}…", task_id.chars().take(LIMIT).collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::wait_before_next_poll;
    use crate::tools::mcp::tasks;
    use crate::tools::mcp::test_context::{NoProgress, context, runtime};
    use rustx_transcript::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
    use rustx_transcript::runtime::types::CancellationReason;

    #[tokio::test(start_paused = true)]
    async fn mcp_tasks_poll_wait_preserves_hints_and_is_interruptible() {
        use futures_util::FutureExt as _;
        use std::time::Duration;
        let (_directory, runtime) = runtime("conv_d291e9cf-f815-71c6-a54a-0fcd24614d46");
        let context = context(&runtime, None, &NoProgress);
        for (hint, millis) in [
            (None, 500),
            (Some(0), 25),
            (Some(500), 500),
            (Some(60_000), 60_000),
        ] {
            let wait = wait_before_next_poll(tasks::poll_interval(hint), &context);
            tokio::pin!(wait);
            assert!(wait.as_mut().now_or_never().is_none());
            tokio::time::advance(Duration::from_millis(millis - 1)).await;
            assert!(wait.as_mut().now_or_never().is_none());
            tokio::time::advance(Duration::from_millis(1)).await;
            assert!(wait.await);
        }
        let signal = CancellationSignal::new();
        let mut context = context;
        context.cancellation =
            ExecutionCancellation::detached(signal.clone(), CancellationReason::UserRequested);
        let wait = wait_before_next_poll(tasks::poll_interval(Some(u64::MAX)), &context);
        tokio::pin!(wait);
        assert!(wait.as_mut().now_or_never().is_none());
        signal.cancel();
        assert!(!wait.await);
    }
}

use super::recovery::SemanticGenerationRecovery;
use super::request::FrozenLogicalInput;
use super::stream::{ModelInvocation, StreamTerminal};
use super::terminal::{Terminal, TerminalCommitState};
use super::{AgentExecution, AgentExecutionResult, MAX_TRANSIENT_MODEL_RETRIES_PER_LOGICAL_STEP};
use crate::context::AcceptedContext;
use crate::runtime::identity::MessageId;
use crate::runtime::inbound::{FreshInboundTurn, InitialTurnTrigger};
use rustx_events::types::RuntimeEventEnvelope;
use rustx_events::types::{AttemptFailure, RuntimeEvent};
use rustx_host::assembly::ModelEventAssembler;
use rustx_model::snapshot::RequestIdentity;
use rustx_transcript::message::types::{AssistantContentBlock, MessageBlock};
use rustx_transcript::runtime::types::RuntimeError;

const MISSING_WORKFLOW_OUTPUT: &str = "Workflow Agent execution must terminate with workflow_output(value), not ordinary Assistant text";

pub(super) struct LogicalStep {
    pub(super) transient_retries: u32,
    pub(super) deferred: Option<rustx_session::work::DeferredPoll>,
    pub(super) overflow_retries: u32,
    pub(super) max_retries: u32,
    pub(super) activation: Option<rustx_session::request::ActivationBudget>,
    pub(super) compaction_budget: Option<crate::context::compaction_budget::CompactionBudget>,
    pub(super) deferred_compaction: Option<crate::runtime::identity::CompactionOperationId>,
    pub(super) frozen_workflow_feedback: Option<String>,
    pub(super) recall_pointers: Option<String>,
    pub(super) semantic_recovery: SemanticGenerationRecovery,
    pub(super) accepted_context: Option<AcceptedContext>,
    pub(super) current_input: Option<Box<FrozenLogicalInput>>,
    pub(super) context_ids: Vec<MessageId>,
    pub(super) last_started_request: Option<RequestIdentity>,
    pub(super) terminal_commit_state: TerminalCommitState,
}

impl LogicalStep {
    pub(super) fn report_only(&self) -> bool {
        self.activation
            .as_ref()
            .is_some_and(rustx_session::request::ActivationBudget::report_only)
    }

    pub(super) fn expired(&self) -> Option<Terminal> {
        self.activation
            .as_ref()
            .filter(|budget| chrono::Utc::now() >= budget.expires_at)
            .map(|_| Terminal::Cancelled {
                reason:
                    rustx_transcript::runtime::types::CancellationReason::SubagentExecutionDeadlineExceeded,
            })
    }

    pub(super) fn begin(frozen_workflow_feedback: Option<String>) -> Self {
        Self {
            transient_retries: 0,
            deferred: None,
            overflow_retries: 0,
            max_retries: MAX_TRANSIENT_MODEL_RETRIES_PER_LOGICAL_STEP,
            frozen_workflow_feedback,
            recall_pointers: None,
            activation: None,
            compaction_budget: None,
            deferred_compaction: None,
            semantic_recovery: SemanticGenerationRecovery::default(),
            accepted_context: None,
            current_input: None,
            context_ids: Vec::new(),
            last_started_request: None,
            terminal_commit_state: TerminalCommitState::Ready,
        }
    }
}
pub(crate) struct SettledExecution<'a> {
    execution: AgentExecution<'a>,
    terminal: Terminal,
}

impl SettledExecution<'_> {
    pub(crate) fn publish(mut self) -> AgentExecutionResult {
        self.execution.emit_terminal(&self.terminal);
        AgentExecutionResult {
            attempt_id: self.execution.request.attempt_id,
            outcome: self.terminal.outcome(),
            conversation: self.execution.conversation,
            durable_failure: self.execution.durable_failure,
            durable_failure_kind: self.execution.durable_failure_kind,
            permission_reminder_consumed: self.execution.permission_reminder.consumed_mode(),
            permission_task_message: self.execution.committed_permission_task_message,
        }
    }
}

use super::start::StartedModelTurn;
use super::tools::{CallSlot, FrozenToolHooks, ToolResults};
use rustx_host::agent::{self, Batch, Results, Retry, Step, Turn};
use rustx_session::claim::{Action, ToolBatch};

pub(super) struct ToolPlan {
    pub(super) slots: Vec<CallSlot>,
    pub(super) hooks: FrozenToolHooks,
    pub(super) guidance: super::tools::Guidance,
}

pub(super) type Next = Step<StartedModelTurn, ToolPlan, ToolResults>;

struct Attempt<'b, 'a> {
    execution: &'b mut AgentExecution<'a>,
    pending: Option<RuntimeEventEnvelope>,
}

impl agent::Agent for Attempt<'_, '_> {
    type Request = StartedModelTurn;
    type Tools = ToolPlan;
    type Results = ToolResults;
    type End = Terminal;

    async fn prepare(&mut self, turn: Turn) -> Result<Self::Request, Terminal> {
        let execution = &mut *self.execution;
        if execution.turn > 0
            && execution.pending_fresh_inbound.is_none()
            && !execution.queued_stop()
        {
            execution.safe_boundary_drain()?;
        }
        #[cfg(test)]
        if execution.turn > 0
            && let Some(pause) = &execution
                .pauses
                .continuation_pause
                .lock()
                .expect("continuation pause lock")
                .as_ref()
        {
            pause.park_at_continuation_boundary();
        }
        if execution.cancellation.is_cancelled() {
            return Err(execution.cancelled_terminal());
        }
        if execution.cancellation.interaction_failed() {
            return Err(AgentExecution::interaction_failure_terminal());
        }
        execution.begin_turn(turn, self.pending.take()).await
    }

    async fn request(&mut self, request: Self::Request) -> Result<Next, Terminal> {
        let invocation = self.execution.consume_invocation(request).await?;
        self.execution.finish_request(invocation).await
    }

    async fn retry(&mut self, retry: Retry) -> Result<Self::Request, Terminal> {
        let execution = &mut *self.execution;
        match retry {
            Retry::Checkpoint(input) => {
                execution.turn += 1;
                execution.check_activation_budget()?;
                execution.resume_request(input).await
            }
            Retry::Rebuild(stage) => execution.rebuild_request(stage).await,
            Retry::Backoff { plan, deadline_ms } => {
                execution.logical_step.transient_retries = plan.index;
                execution.wait_for_retry_backoff(deadline_ms).await?;
                execution.retry_frozen_model_turn(plan.number, plan.delay_ms)
            }
        }
    }

    async fn tools(&mut self, batch: Batch<ToolPlan>) -> Result<Self::Results, Terminal> {
        let execution = &mut *self.execution;
        let (plan, order) = match batch {
            Batch::Prepared(plan, order) => (plan, order),
            Batch::Open(batch) => execution.tool_plan(*batch)?,
        };
        execution
            .execute_tools(plan, order)
            .await
            .map_err(|error| execution.tool_failure(error))
    }

    async fn after_tools(&mut self, results: Results<Self::Results>) -> Result<(), Terminal> {
        let execution = &mut *self.execution;
        let results = match results {
            Results::Committed(results) => results,
            Results::Stored {
                post,
                assistant,
                binding,
                anchor,
            } => {
                if let Some(binding) = binding
                    && execution.script_binding().as_ref() != Ok(&binding)
                {
                    return Err(execution.durable_failure_terminal(
                        "script continuation environment changed",
                        &assistant,
                    ));
                }
                ToolResults {
                    post: post.map(|p| *p),
                    anchor: Some(anchor),
                    settled: Vec::new(),
                    error: None,
                }
            }
        };
        execution
            .run_post_hooks(results.post.as_ref())
            .await
            .map_err(|error| {
                execution.durable_failure_terminal("settle post-tool observers", &error)
            })?;
        execution.pending_post_tool_batch = Some(super::tools::PendingPostToolBatch {
            opportunity: rustx_model::context::contribution::PostToolBatchOpportunity {},
            transcript_anchor: results.anchor,
        });
        crate::runtime::process_death::reach("after:post_tool_batch_marker");
        if let Some(error) = results.error {
            return Err(execution.tool_failure(error));
        }
        if execution.cancellation.is_cancelled() {
            return Err(execution.cancelled_terminal());
        }
        execution
            .run_tool_result_observations(&results.settled)
            .await?;
        if let Some(terminal) = execution.malformed_limit() {
            return Err(terminal);
        }
        Ok(())
    }

    async fn stop(&mut self, reclaim: bool) -> Result<(), Terminal> {
        let boundary = self
            .execution
            .stop_boundary
            .take()
            .expect("reserved Stop action");
        self.execution
            .run_stop_boundary(boundary, reclaim)
            .await
            .map_or(Ok(()), Err)
    }
}

impl<'a> AgentExecution<'a> {
    /// Execute the Host task and publish its terminal outcome.
    pub fn run(self) -> futures_util::future::BoxFuture<'a, AgentExecutionResult> {
        Box::pin(async move { self.run_to_settlement().await.publish() })
    }

    /// Return the frozen outcome to the conversation runtime before publication.
    /// The Agent Loop does not own Git/filesystem observation work.
    pub(crate) fn run_to_settlement(
        self,
    ) -> futures_util::future::BoxFuture<'a, SettledExecution<'a>> {
        Box::pin(self.run_owned())
    }

    fn bind_permission_task(&mut self) {
        if self.durable_failure.is_some() {
            return;
        }

        let Some(id) = self.committed_permission_task_message.clone() else {
            return;
        };
        let select = |messages: &[MessageBlock]| {
            crate::runtime::permission::PermissionTaskEvidence::select(messages, false, |id| {
                self.store.verified_fleet(id)
            })?
            .filter(|task| task.message_id() == Some(&id))
            .ok_or_else(|| {
                rustx_session::StoreError::InvalidReference(
                    "native permission task does not name an ordinary canonical input".into(),
                )
            })
        };
        let task = match self.conversation.get(&id) {
            Some(message) => select(std::slice::from_ref(message)),
            None => self
                .store
                .load_messages(std::slice::from_ref(&id))
                .and_then(|messages| select(&messages)),
        };
        match task {
            Ok(task) => self.permission_task = Some(std::sync::Arc::new(task)),
            Err(error) => {
                self.durable_failure = Some(format!("native permission task read failed: {error}"));
            }
        }
    }

    fn initialize_turn_trigger(&mut self) {
        self.pending_fresh_inbound = match &self.request.initial_turn_trigger {
            InitialTurnTrigger::FreshInbound(fresh) => {
                self.active_input_wave_ids = fresh.message_ids().to_vec();
                Some(fresh.clone())
            }
            InitialTurnTrigger::Continuation => None,
        };
    }

    async fn run_owned(mut self) -> SettledExecution<'a> {
        let entry = std::mem::replace(&mut self.entry, Action::Begin);
        let mut pending =
            (matches!(entry, Action::Begin) && self.staged_inbound.is_none()).then(|| {
                self.event_envelope(RuntimeEvent::AttemptStarted {
                    attempt_id: self.request.attempt_id.clone(),
                })
            });
        self.bind_permission_task();
        self.initialize_turn_trigger();
        let mut terminal = if let Some(failure) = self.durable_failure_terminal_from_state() {
            failure
        } else {
            let mut attempt = Attempt {
                execution: &mut self,
                pending: pending.take(),
            };
            let result = agent::run(&mut attempt, entry).await;
            pending = attempt.pending;
            result
        };
        if self.logical_step.deferred.is_some() {
            self.cancel_deferred().await;
        }
        if !self.publication_settlement_failed
            && let Err(error) = self.abort_publication()
        {
            self.logical_step.terminal_commit_state = TerminalCommitState::Blocked;
            terminal = Terminal::Failed {
                failure: AttemptFailure::Runtime { error },
            };
        }
        if let Some(attempt) = pending {
            self.record_step(self.store.commit_attempt_boundary(attempt));
            if let Some(message) = self.durable_failure.clone() {
                terminal = Terminal::Failed {
                    failure: AttemptFailure::Runtime {
                        error: RuntimeError::DurableStore { message },
                    },
                };
            }
        }
        self.settle(&terminal);
        SettledExecution {
            execution: self,
            terminal,
        }
    }

    fn check_activation_budget(&mut self) -> Result<(), Terminal> {
        if self.role.is_root() {
            return Ok(());
        }
        self.logical_step.activation = self
            .store
            .activation_budget()
            .map_err(|error| self.durable_failure_terminal("read activation budget", &error))?;
        if let Some(terminal) = self.logical_step.expired() {
            return Err(terminal);
        }
        if self
            .logical_step
            .activation
            .as_ref()
            .is_some_and(rustx_session::request::ActivationBudget::exhausted)
        {
            return Err(Terminal::ActivationExhausted);
        }
        Ok(())
    }

    async fn begin_turn(
        &mut self,
        turn: Turn,
        attempt: Option<RuntimeEventEnvelope>,
    ) -> Result<StartedModelTurn, Terminal> {
        self.turn += 1;
        self.logical_step = LogicalStep::begin(self.workflow_output_feedback.take());
        self.context_runtime.engine.clear_media();
        if let Some(attempt) = attempt {
            match self
                .store
                .commit_attempt_first_turn(attempt, self.event_envelope(RuntimeEvent::TurnStarted))
            {
                Ok(events) => {
                    for event in events {
                        self.record_persisted_event(&event);
                    }
                }
                Err(error) => self.record_event_failure(&error),
            }
        } else if turn == Turn::Advance {
            self.advance_turn(rustx_session::TurnStep::Start);
        }
        if let Some(failure) = self.durable_failure_terminal_from_state() {
            return Err(failure);
        }
        self.check_activation_budget()?;
        let permission_task = self.permission_task.clone();
        loop {
            let prepared = match Box::pin(self.prepare_model_turn(0)).await {
                Ok(prepared) => prepared,
                Err(terminal) => return Err(terminal),
            };
            let mailbox = self.tool_runtime.mailbox();
            if self.queued_stop() {
                crate::runtime::process_death::reach("before:queued_hook_model_arbitration");
                #[cfg(test)]
                self.pause_before_start_arbitration();
            }
            let guard = self.queued_stop().then(|| {
                mailbox
                    .steering
                    .lock()
                    .expect("continuation model-start arbitration")
            });
            if guard.is_some() {
                match self.drain_stop_steering() {
                    Ok(true) => {
                        if let Some(boundary) = &mut self.stop_boundary {
                            boundary.state = rustx_transcript::hooks::StopBoundaryState::Spent;
                        }
                        self.logical_step.accepted_context = None;
                        drop(guard);
                        continue;
                    }
                    Err(terminal) => return Err(terminal),
                    Ok(false) => {}
                }
            }
            match self.start_model_turn(prepared) {
                Ok(Some(started)) => {
                    if guard.is_some()
                        && let Some(boundary) = &mut self.stop_boundary
                    {
                        boundary.state = rustx_transcript::hooks::StopBoundaryState::Spent;
                    }
                    return Ok(started);
                }
                Ok(None) => {
                    self.logical_step.accepted_context = None;
                    self.permission_task.clone_from(&permission_task);
                    *self.goal_human_grant.get_mut().expect("Goal authorization") = None;
                    *self
                        .schedule_authorization
                        .get_mut()
                        .expect("Schedule authorization") = None;
                    self.context_runtime.engine.clear_media();
                    if self.staged_inbound.is_none() {
                        continue;
                    }
                    match self.refresh_staged_inbound() {
                        Ok(true) => (),
                        Ok(false) => return Err(self.cancelled_terminal()),
                        Err(terminal) => return Err(terminal),
                    }
                }
                Err(terminal) => return Err(terminal),
            }
        }
    }

    async fn finish_request(&mut self, invocation: ModelInvocation) -> Result<Next, Terminal> {
        let ModelInvocation {
            message_id,
            assembler,
            terminal,
        } = invocation;
        match terminal {
            StreamTerminal::Completed => {
                self.logical_step.semantic_recovery.resolve();
                self.complete_turn(message_id, assembler).await
            }
            StreamTerminal::Retry(retry) => Ok(Step::Retry(retry)),
            StreamTerminal::Failed { error } => {
                self.cancel_deferred().await;
                Err(Terminal::Failed {
                    failure: AttemptFailure::Model { error },
                })
            }
        }
    }
    #[allow(clippy::too_many_lines)]
    async fn complete_turn(
        &mut self,
        assistant_message_id: MessageId,
        assembler: ModelEventAssembler,
    ) -> Result<Next, Terminal> {
        let mut turn_assembly = match assembler.finish() {
            Ok(assembly) => assembly,
            Err(error) => {
                return Err(Terminal::Failed {
                    failure: AttemptFailure::Runtime { error },
                });
            }
        };
        let origin = self
            .request
            .model
            .primary()
            .invocation_config()
            .replay_origin();
        for block in &mut turn_assembly.content {
            if let rustx_transcript::message::types::AssistantContentBlock::Reasoning(reasoning) =
                block
            {
                reasoning.origin.clone_from(&origin);
            }
        }
        self.pending_fresh_inbound = None;
        let reported_usage = turn_assembly.usage;
        let Some(request_id) = self.last_request_id.clone() else {
            return Err(Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::ContractViolation {
                        message: "a model stream completed with no started request".to_owned(),
                    },
                },
            });
        };
        let Some(owner) = self.exact_started_request_owner(&request_id) else {
            return Err(Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::ContractViolation {
                        message:
                            "a model stream completed without the matching durable start identity"
                                .to_owned(),
                    },
                },
            });
        };
        let finish_reason = turn_assembly.finish_reason.clone();
        let generation = self.settle_generation_evidence();
        let completion = self.event_envelope(RuntimeEvent::ModelRequestCompleted {
            owner,
            request_id,
            finish_reason: finish_reason.clone(),
            usage: reported_usage.clone(),
            generation,
        });
        self.publication
            .as_mut()
            .expect("completed request owns publication")
            .provider_completion = Some(completion);
        let has_tool_calls = !turn_assembly.tool_calls.is_empty();
        let workflow_output = self.role.workflow_output().cloned();
        let protocol_call = workflow_output.as_ref().and_then(|_| {
            turn_assembly.tool_calls.iter().find(|call| {
                call.name == rustx_transcript::runtime::workflow::WORKFLOW_OUTPUT_TOOL_NAME
            })
        });
        let forbidden_action = self.logical_step.report_only()
            && has_tool_calls
            && !(protocol_call.is_some() && turn_assembly.tool_calls.len() == 1);
        if (forbidden_action || protocol_call.is_some())
            && let Err(error) = self.finish_unaccepted_request()
        {
            return Err(Terminal::Failed {
                failure: AttemptFailure::Runtime { error },
            });
        }
        if let Some(terminal) = self.logical_step.expired() {
            return Err(terminal);
        }
        if forbidden_action {
            return Err(Terminal::ActivationExhausted);
        }
        if let Some(usage) = &reported_usage {
            self.record_provider_observation(usage);
        }
        self.pending_continuation = turn_assembly.continuation;
        if self.pending_continuation.is_some() {
            self.continuation_owner = Some(assistant_message_id.clone());
        } else {
            self.retire_continuation();
        }
        if let Some(workflow_output) = workflow_output {
            if let Some(protocol_call) = protocol_call {
                if self.cancellation.is_cancelled() {
                    let reason = self.cancellation.reason();
                    let _ = workflow_output.cancel(reason);
                    return Err(Terminal::Cancelled { reason });
                }
                let truncated =
                    finish_reason == rustx_transcript::model::finish::ModelFinishReason::Length;
                if turn_assembly.tool_calls.len() != 1 {
                    let malformed_batch = truncated
                        || turn_assembly
                            .tool_calls
                            .iter()
                            .all(|call| self.is_malformed_call(call));
                    self.reject_workflow_output_turn(
                        "workflow_output must be the sole tool-shaped call in an Assistant turn",
                    );
                    if malformed_batch {
                        return self
                            .count_malformed_tool_batch()
                            .map_or(Ok(Step::Prepare(Turn::Advance)), Err);
                    }
                    self.malformed_tool_batches = 0;
                    return Ok(Step::Prepare(Turn::Advance));
                }
                let malformed = if truncated {
                    Some("workflow_output was not committed: the response hit the output token limit, so its value may be truncated. Call workflow_output again with the complete value.".to_owned())
                } else {
                    protocol_call
                        .arguments_error
                        .as_ref()
                        .map(|error| format!("workflow_output was not committed: {error}"))
                };
                if let Some(feedback) = malformed {
                    self.reject_workflow_output_turn(&feedback);
                    return self
                        .count_malformed_tool_batch()
                        .map_or(Ok(Step::Prepare(Turn::Advance)), Err);
                }
                self.malformed_tool_batches = 0;
                match workflow_output.submit(protocol_call.arguments.clone()) {
                    crate::runtime::workflow::WorkflowOutputSubmission::Committed => {
                        self.retire_continuation();
                        self.logical_step.current_input = None;
                        self.finish_workflow_turn();
                        return Err(Terminal::Completed { finish_reason });
                    }
                    crate::runtime::workflow::WorkflowOutputSubmission::Invalid(feedback) => {
                        self.reject_workflow_output_turn(&feedback);
                        return Ok(Step::Prepare(Turn::Advance));
                    }
                    crate::runtime::workflow::WorkflowOutputSubmission::Stale => {
                        self.reject_workflow_output_turn(
                            "workflow_output arrived after the AgentRun terminal state",
                        );
                        return Ok(Step::Prepare(Turn::Advance));
                    }
                }
            }
            if !has_tool_calls {
                if self.cancellation.is_cancelled() {
                    let reason = self.cancellation.reason();
                    let _ = workflow_output.cancel(reason);
                    return Err(Terminal::Cancelled { reason });
                }
                self.check_activation_budget()?;
                self.correct_workflow_output()?;
                self.malformed_tool_batches = 0;
                self.stage_workflow_feedback(MISSING_WORKFLOW_OUTPUT);
                return Ok(Step::Prepare(Turn::Advance));
            }
        }
        let (preflight, guidance) =
            match self.preflight_tool_calls(&turn_assembly.tool_calls, None, &finish_reason) {
                Ok(outcomes) => outcomes,
                Err(error) => {
                    return Err(Terminal::Failed {
                        failure: AttemptFailure::Runtime { error },
                    });
                }
            };
        let malformed_batch = has_tool_calls
            && (finish_reason == rustx_transcript::model::finish::ModelFinishReason::Length
                || turn_assembly
                    .tool_calls
                    .iter()
                    .zip(&preflight)
                    .all(|(call, outcome)| malformed_call(call, outcome)));
        self.malformed_tool_batches = if malformed_batch {
            self.malformed_tool_batches + 1
        } else {
            0
        };
        if !has_tool_calls && self.cancellation.is_cancelled() {
            return Err(Terminal::Cancelled {
                reason: self.cancellation.reason(),
            });
        }
        let hooks = self
            .freeze_tool_hooks(&assistant_message_id, &preflight)
            .await;
        if let Some(terminal) = self.logical_step.expired() {
            return Err(terminal);
        }
        let slots = Self::tool_slots(turn_assembly.tool_calls, preflight);
        let stop = if has_tool_calls {
            None
        } else {
            self.plan_stop(&assistant_message_id, &turn_assembly.content)
                .await
        };
        let next = match self.commit_model_output(
            MessageBlock::Assistant(rustx_transcript::message::types::AssistantMessageBlock {
                aborted: false,
                id: assistant_message_id.clone(),
                content: turn_assembly.content,
            }),
            ToolPlan {
                slots,
                hooks,
                guidance,
            },
            stop.as_ref(),
        ) {
            Ok(next) => next,
            Err(error) => {
                return Err(self.commit_failure_terminal(
                    "the assembled Assistant message cannot be committed",
                    error,
                ));
            }
        };
        self.compaction_control.accepted_step();
        let input = self.logical_step.current_input.take();
        self.continuation_source = if self.pending_continuation.is_some() {
            let input = input.expect("accepted output has frozen actual request");
            let output = self
                .conversation
                .get(&assistant_message_id)
                .expect("accepted Assistant is committed");
            Some(
                rustx_model::accepted::AcceptedOutputContinuationSource::from_accepted_output(
                    input.snapshot.request_id.clone(),
                    &self.request.conversation_id,
                    input.request.input().messages.semantic_fingerprint(),
                    output,
                )
                .expect("canonical accepted output is Assistant"),
            )
        } else {
            None
        };
        next.ok_or(Terminal::Completed { finish_reason })
    }

    fn tool_plan(
        &mut self,
        batch: ToolBatch,
    ) -> Result<(ToolPlan, rustx_session::ToolOrder), Terminal> {
        use rustx_transcript::message::types::MessageBlock;
        self.turn += 1;
        self.check_activation_budget()?;
        let ToolBatch {
            order,
            assistant,
            calls: recovered,
            pre,
            post,
        } = batch;
        let calls = assistant
            .content
            .iter()
            .filter_map(|block| match block {
                AssistantContentBlock::ToolCall(call) => Some(call.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        if let Err(error) = self.conversation.commit(MessageBlock::Assistant(assistant)) {
            return Err(self.durable_failure_terminal("restore admitted assistant", &error));
        }
        let (preflight, guidance) = match self.preflight_tool_calls(
            &calls,
            Some(&order),
            &rustx_transcript::model::finish::ModelFinishReason::ToolCalls,
        ) {
            Ok(outcomes) => outcomes,
            Err(error) => {
                return Err(Terminal::Failed {
                    failure: AttemptFailure::Runtime { error },
                });
            }
        };
        let mut slots = Self::tool_slots(calls, preflight);
        for (index, (slot, call)) in slots.iter_mut().zip(recovered).enumerate() {
            slot.resume(self, index, call);
        }
        let hooks = match self.recover_tool_hooks(pre.as_deref(), post) {
            Ok(hooks) => hooks,
            Err(error) => {
                return Err(self.durable_failure_terminal("restore tool hook receipts", &error));
            }
        };

        Ok((
            ToolPlan {
                slots,
                hooks,
                guidance,
            },
            order,
        ))
    }

    fn tool_failure(&mut self, error: super::terminal::CanonicalCommitError) -> Terminal {
        if self.cancellation.is_cancelled()
            && matches!(error, super::terminal::CanonicalCommitError::Interaction(_))
        {
            return self.cancelled_terminal();
        }
        self.commit_failure_terminal("a tool result cannot be committed", error)
    }

    fn is_malformed_call(&self, call: &rustx_transcript::tools::types::ToolCall) -> bool {
        call.arguments_error.is_some()
            || (call.name != rustx_transcript::runtime::workflow::WORKFLOW_OUTPUT_TOOL_NAME
                && self
                    .tool_registry()
                    .preflight(call)
                    .is_ok_and(|outcome| malformed_call(call, &outcome)))
    }

    fn count_malformed_tool_batch(&mut self) -> Option<Terminal> {
        self.malformed_tool_batches += 1;
        self.malformed_limit()
    }

    fn malformed_limit(&self) -> Option<Terminal> {
        (self.malformed_tool_batches >= super::MAX_CONSECUTIVE_MALFORMED_TOOL_BATCHES).then_some(
            Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::MalformedToolCallLimit {
                        batches: self.malformed_tool_batches,
                    },
                },
            },
        )
    }

    fn reject_workflow_output_turn(&mut self, feedback: &str) {
        self.finish_workflow_turn();
        self.stage_workflow_feedback(feedback);
    }

    fn stage_workflow_feedback(&mut self, feedback: &str) {
        self.workflow_output_feedback = Some(crate::runtime::subagent::bound_utf8(
            feedback.to_owned(),
            2048,
        ));
        self.retire_continuation();
        self.logical_step.current_input = None;
    }

    pub(super) fn retire_continuation(&mut self) {
        self.pending_continuation = None;
        self.continuation_source = None;
        self.continuation_owner = None;
    }

    pub(super) fn stage_step(&mut self, batch: rustx_session::PendingBatch) {
        let ids: Vec<MessageId> = batch
            .items
            .iter()
            .map(|item| item.message.id.clone())
            .collect();
        self.active_input_wave_ids.clone_from(&ids);
        self.pending_fresh_inbound =
            Some(FreshInboundTurn::new(ids).expect("selected step has unique inputs"));
        self.staged_inbound = Some(super::StagedInbound::Step(batch.into()));
    }

    fn refresh_staged_inbound(&mut self) -> Result<bool, Terminal> {
        let staged = self.staged_inbound.as_ref().expect("stale staged input");
        let mailbox = self.tool_runtime.mailbox();
        let current = match staged {
            super::StagedInbound::Step(_) => mailbox.select_steering_batch().map(|batch| {
                batch
                    .map(std::sync::Arc::new)
                    .map(super::StagedInbound::Step)
            }),
            super::StagedInbound::Initial(_, received) => mailbox
                .select_idle_batch()
                .map(|batch| batch.map(|batch| super::StagedInbound::initial(batch, *received))),
        }
        .map_err(|error| self.durable_failure_terminal("read changed pending input", &error))?;
        let Some(current) = current else {
            if let Some(super::StagedInbound::Initial(batch, _)) = &mut self.staged_inbound {
                std::sync::Arc::make_mut(batch).items.clear();
                self.active_input_wave_ids.clear();
                return Ok(false);
            }
            self.staged_inbound = None;
            self.pending_fresh_inbound = None;
            self.active_input_wave_ids.clear();
            return Ok(true);
        };
        let batch = self.staged_inbound.insert(current).batch();
        let ids: Vec<MessageId> = batch
            .items
            .iter()
            .map(|item| item.message.id.clone())
            .collect();
        self.pending_fresh_inbound = FreshInboundTurn::new(ids.clone()).ok();
        self.active_input_wave_ids = if self.pending_fresh_inbound.is_some() {
            ids
        } else {
            Vec::new()
        };
        Ok(self.pending_fresh_inbound.is_some())
    }

    pub(super) fn install_adopted_boundary(
        &mut self,
        mut adopted: rustx_session::AdoptedBatch,
    ) -> bool {
        if adopted.items.is_empty() {
            return false;
        }
        let adoption = adopted.adoption.take();
        let fresh = FreshInboundTurn::new(
            adopted
                .items
                .iter()
                .map(|item| item.message.id.clone())
                .collect(),
        )
        .expect("nonempty ordered committed identities");
        for (commit, receipt) in adopted.into_commits() {
            self.install_observed_canonical(commit, &receipt);
        }
        if let Some(adoption) = adoption.as_ref() {
            self.delivery
                .committed_event(&self.request.attempt_id, adoption);
        }
        self.active_input_wave_ids = fresh.message_ids().to_vec();
        self.pending_fresh_inbound = Some(fresh);
        true
    }

    fn safe_boundary_drain(&mut self) -> Result<bool, Terminal> {
        let owner = self.tool_runtime.mailbox().steering.clone();
        let mut gate = owner.lock().expect("steering admission");
        let result = self.drain_steering();
        if result.is_err() {
            gate.target.close(&self.request.attempt_id);
        }
        result
    }

    pub(super) fn drain_steering(&mut self) -> Result<bool, Terminal> {
        let mailbox = self.tool_runtime.mailbox();
        if self.cancellation.is_cancelled() {
            return Err(Terminal::Cancelled {
                reason: self.cancellation.reason(),
            });
        }
        let batch = match mailbox.select_steering_batch() {
            Ok(Some(batch)) => batch,
            Ok(None) => return Ok(false),
            Err(error) => {
                return Err(self.durable_failure_terminal(
                    "the durable pending inbound inbox cannot be selected",
                    &error,
                ));
            }
        };
        if batch.requires_request_commit() {
            self.stage_step(batch);
            return Ok(true);
        }
        let adopted = mailbox
            .adopt_pending_batch(&batch, Some(self.request.attempt_id.clone()))
            .map_err(|error| {
                self.durable_failure_terminal("a selected inbound batch cannot be adopted", &error)
            })?;
        Ok(self.install_adopted_boundary(adopted))
    }
}

fn malformed_call(
    call: &rustx_transcript::tools::types::ToolCall,
    outcome: &crate::tools::PreflightOutcome,
) -> bool {
    call.arguments_error.is_some()
        || matches!(outcome, crate::tools::PreflightOutcome::Undeclared { .. })
}

#[cfg(test)]
pub(super) mod tests;

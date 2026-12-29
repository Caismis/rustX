use super::recovery::SemanticGenerationRecovery;
use super::recovery::{SemanticGenerationAnomaly, retry_index, transient_retry_delay_ms};
use super::request::FrozenLogicalInput;
use super::stream::{ModelInvocation, StreamTerminal};
use super::terminal::{Terminal, TerminalCommitState};
use super::{
    AgentExecution, AgentExecutionResult, MAX_CONTEXT_OVERFLOW_RETRIES_PER_MODEL_TURN,
    MAX_TRANSIENT_MODEL_RETRIES_PER_LOGICAL_STEP,
};
use crate::context::AcceptedContext;
use crate::durable::observation::NativeObservationBatch;
use crate::events::types::RuntimeEventEnvelope;
use crate::events::types::{AttemptFailure, RuntimeEvent};
use crate::message::types::{AssistantContentBlock, ContentBlockIndex, ToolCallOccurrenceRef};
use crate::model::assembly::ModelEventAssembler;
use crate::model::error::ModelErrorKind;
use crate::model::snapshot::RequestIdentity;
use crate::runtime::identity::MessageId;
use crate::runtime::inbound::{FreshInboundTurn, InitialTurnTrigger};
use crate::runtime::types::RuntimeError;

#[cfg(verus_only)]
use vstd::prelude::*;

#[cfg_attr(verus_only, verus_verify)]
enum Retry {
    Corrective,
    Overflow(u32),
    Transient(u32),
    Stop,
}

#[cfg_attr(verus_only, verus_spec(choice => ensures
    (choice is Corrective) == corrective,
    (choice is Overflow) == (!corrective && overflow && compact.is_some()),
    (choice is Transient) == (!corrective && !overflow && transient && repeat.is_some()),
    match choice {
        Retry::Overflow(n) => compact == Some(n),
        Retry::Transient(n) => repeat == Some(n),
        _ => true,
    },
))]
fn retry_choice(
    corrective: bool,
    overflow: bool,
    transient: bool,
    compact: Option<u32>,
    repeat: Option<u32>,
) -> Retry {
    if corrective {
        Retry::Corrective
    } else if overflow {
        match compact {
            Some(n) => Retry::Overflow(n),
            None => Retry::Stop,
        }
    } else if transient {
        match repeat {
            Some(n) => Retry::Transient(n),
            None => Retry::Stop,
        }
    } else {
        Retry::Stop
    }
}

pub(super) struct LogicalStep {
    pub(super) activation: Option<crate::durable::store::request::ActivationBudget>,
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
            .is_some_and(crate::durable::store::request::ActivationBudget::report_only)
    }

    pub(super) fn expired(&self) -> Option<Terminal> {
        self.activation
            .as_ref()
            .filter(|budget| chrono::Utc::now() >= budget.expires_at)
            .map(|_| Terminal::Cancelled {
                reason:
                    crate::runtime::types::CancellationReason::SubagentExecutionDeadlineExceeded,
            })
    }

    pub(super) fn begin(frozen_workflow_feedback: Option<String>) -> Self {
        Self {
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
        let retained_inbox = self.execution.emit_terminal(&self.terminal);
        AgentExecutionResult {
            attempt_id: self.execution.request.attempt_id,
            outcome: self.terminal.outcome(),
            terminal_state: self.execution.state.state(),
            conversation: self.execution.conversation,
            durable_failure: self.execution.durable_failure,
            durable_failure_kind: self.execution.durable_failure_kind,
            permission_reminder_consumed: self.execution.permission_reminder.consumed_mode(),
            permission_task_message: self.execution.committed_permission_task_message,
            retained_inbox,
        }
    }
}

impl<'a> AgentExecution<'a> {
    /// Runs the attempt to its execution settlement candidate.
    ///
    /// The execution state machine is the settlement authority: the machine
    /// is settled (`complete()` for success, `fail()` for failure and
    /// cancellation) immediately before the single attempt terminal
    /// `RuntimeEvent` is attempted. A terminal Event Journal append failure
    /// does not fabricate an event; the result reports that durable failure
    /// separately.
    ///
    /// # Panics
    ///
    /// Panics only when the loop violates its own state-machine invariants;
    /// a durable terminal write failure is an explicit result, not a panic.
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
        let Some(id) = self
            .recovered_permission_task_message
            .take()
            .or_else(|| self.committed_permission_task_message.clone())
        else {
            return;
        };
        let task = self
            .store
            .load_messages(std::slice::from_ref(&id))
            .and_then(|messages| {
                crate::runtime::permission::PermissionTaskEvidence::select(
                    &messages,
                    false,
                    |id| self.store.verified_fleet(id),
                )?
                .filter(|task| task.message_id() == Some(&id))
                .ok_or_else(|| {
                    crate::durable::ConversationStoreError::InvalidReference(
                        "native permission task does not name an ordinary canonical input".into(),
                    )
                })
            });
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
        let mut pending_attempt = (!self.next_turn_started
            && self.staged_inbound.is_none()
            && self.resume_tool_batch.is_none())
        .then(|| {
            self.event_envelope(RuntimeEvent::AttemptStarted {
                attempt_id: self.request.attempt_id.clone(),
            })
        });
        self.bind_permission_task();
        let mut terminal = if let Err(error) = self.state.start() {
            Terminal::Failed {
                failure: AttemptFailure::Runtime { error },
            }
        } else if let Some(failure) = self.durable_failure_terminal_from_state() {
            failure
        } else {
            self.initialize_turn_trigger();
            let mut terminal = None;
            if let Some(batch) = self.resume_tool_batch.take() {
                terminal = Box::pin(self.resume_tools(batch)).await;
            } else if self.tool_runtime.hooks.is_some()
                && matches!(
                    self.request.initial_turn_trigger,
                    InitialTurnTrigger::Continuation
                )
            {
                match self.store.stop_boundary() {
                    Ok(Some(boundary))
                        if boundary.attempt_id == self.request.attempt_id
                            && boundary.state
                                != crate::durable::hooks::StopBoundaryState::Spent =>
                    {
                        pending_attempt = None;
                        if let Ok(turn) = boundary.turn_id.as_str().parse::<u32>() {
                            self.turn = turn;
                            terminal = self.run_stop_boundary(boundary, true).await;
                        } else {
                            terminal = Some(self.durable_failure_terminal(
                                "invalid recovered Stop turn",
                                &boundary.turn_id,
                            ));
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        terminal = Some(self.durable_failure_terminal("read recovered Stop", &e));
                    }
                }
            }
            while terminal.is_none() {
                if self.cancellation.is_cancelled() {
                    terminal = Some(Terminal::Cancelled {
                        reason: self.cancellation.reason(),
                    });
                    break;
                }
                if self.cancellation.interaction_failed() {
                    terminal = Some(Self::interaction_failure_terminal());
                    break;
                }
                terminal = Box::pin(self.run_turn(pending_attempt.take())).await;
                if terminal.is_none() && self.cancellation.interaction_failed() {
                    terminal = Some(Self::interaction_failure_terminal());
                }
                #[cfg(test)]
                if terminal.is_none()
                    && let Some(pause) = &self
                        .pauses
                        .continuation_pause
                        .lock()
                        .expect("continuation pause lock")
                        .as_ref()
                {
                    pause.park_at_continuation_boundary();
                }
            }
            terminal.expect("the attempt must settle")
        };
        if let Some(attempt) = pending_attempt {
            self.emit_envelope(attempt);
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
            .is_some_and(crate::durable::store::request::ActivationBudget::exhausted)
        {
            return Err(Terminal::ActivationExhausted);
        }
        Ok(())
    }

    async fn run_turn(&mut self, attempt: Option<RuntimeEventEnvelope>) -> Option<Terminal> {
        let terminal = Box::pin(self.run_turn_body(attempt)).await;
        if !self.publication_settlement_failed
            && let Err(error) = self.abort_publication()
        {
            self.logical_step.terminal_commit_state = TerminalCommitState::Blocked;
            return Some(Terminal::Failed {
                failure: AttemptFailure::Runtime { error },
            });
        }
        terminal
    }

    #[allow(clippy::too_many_lines)]
    async fn run_turn_body(&mut self, attempt: Option<RuntimeEventEnvelope>) -> Option<Terminal> {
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
                        self.record_persisted_event(event);
                    }
                }
                Err(error) => self.record_event_failure(&error),
            }
        } else if !std::mem::take(&mut self.next_turn_started)
            && !matches!(self.staged_inbound, Some(super::StagedInbound::Initial(_)))
        {
            self.emit(RuntimeEvent::TurnStarted);
        }
        if let Some(message) = self.durable_failure.clone() {
            return Some(Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::DurableStore { message },
                },
            });
        }

        if let Err(terminal) = self.check_activation_budget() {
            return Some(terminal);
        }
        let mut next_request_ordinal = 0_u32;
        let mut transient_retries = 0_u32;
        let mut overflow_retries = 0_u32;
        let permission_task = self.permission_task.clone();
        let started = loop {
            let prepared = match Box::pin(self.prepare_model_turn(next_request_ordinal)).await {
                Ok(prepared) => prepared,
                Err(terminal) => return Some(terminal),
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
                            boundary.state = crate::durable::hooks::StopBoundaryState::Spent;
                        }
                        self.logical_step.accepted_context = None;
                        drop(guard);
                        continue;
                    }
                    Err(terminal) => return Some(terminal),
                    Ok(false) => {}
                }
            }
            match self.start_actual_model_request(prepared, &mut next_request_ordinal) {
                Ok(Some(started)) => {
                    if guard.is_some()
                        && let Some(boundary) = &mut self.stop_boundary
                    {
                        boundary.state = crate::durable::hooks::StopBoundaryState::Spent;
                    }
                    break started;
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
                        Ok(false) => return Some(self.cancelled_terminal()),
                        Err(terminal) => return Some(terminal),
                    }
                }
                Err(terminal) => return Some(terminal),
            }
        };
        let mut invocation = match self.consume_invocation(started).await {
            Ok(invocation) => invocation,
            Err(terminal) => return Some(terminal),
        };

        loop {
            let ModelInvocation {
                message_id,
                assembler,
                terminal,
            } = invocation;
            match terminal {
                StreamTerminal::Completed => {
                    self.logical_step.semantic_recovery.resolve();
                    return self.complete_turn(message_id, assembler).await;
                }
                StreamTerminal::Failed { error } => {
                    let Some(failed_request_id) = self.last_request_id.clone() else {
                        return Some(Terminal::Failed {
                            failure: AttemptFailure::Runtime {
                                error: RuntimeError::ContractViolation {
                                    message: "a model failure has no started request".to_owned(),
                                },
                            },
                        });
                    };

                    let corrective =
                        SemanticGenerationAnomaly::classify(&error).is_some_and(|anomaly| {
                            self.logical_step
                                .semantic_recovery
                                .authorize(anomaly, error.message.clone())
                        });
                    let retry = retry_choice(
                        corrective,
                        error.kind == ModelErrorKind::ContextWindowExceeded,
                        error.retry_disposition
                            == crate::model::error::ModelRetryDisposition::Transient,
                        retry_index(
                            overflow_retries,
                            MAX_CONTEXT_OVERFLOW_RETRIES_PER_MODEL_TURN,
                        ),
                        retry_index(
                            transient_retries,
                            MAX_TRANSIENT_MODEL_RETRIES_PER_LOGICAL_STEP,
                        ),
                    );
                    if let Retry::Corrective = retry {
                        let retry_number = next_request_ordinal;
                        match self
                            .regenerate_after_semantic_anomaly(
                                &failed_request_id,
                                retry_number,
                                &mut next_request_ordinal,
                            )
                            .await
                        {
                            Ok(retry_invocation) => {
                                invocation = retry_invocation;
                                continue;
                            }
                            Err(terminal) => return Some(terminal),
                        }
                    }

                    if let Retry::Overflow(next) = retry {
                        overflow_retries = next;
                        let retry_number = next_request_ordinal;
                        match self
                            .retry_after_overflow(
                                &error,
                                &failed_request_id,
                                retry_number,
                                &mut next_request_ordinal,
                            )
                            .await
                        {
                            Ok(retry_invocation) => {
                                invocation = retry_invocation;
                                continue;
                            }
                            Err(terminal) => return Some(terminal),
                        }
                    }

                    if let Retry::Transient(next) = retry {
                        transient_retries = next;
                        let retry_number = next_request_ordinal;
                        let retry_delay_ms =
                            transient_retry_delay_ms(transient_retries, error.retry_after_ms);
                        let retry_deadline_ms = self
                            .monotonic_clock
                            .now_millis()
                            .saturating_add(retry_delay_ms);
                        if let Err(terminal) = self.schedule_transient_retry(
                            failed_request_id,
                            retry_number,
                            retry_delay_ms,
                            transient_retries,
                        ) {
                            return Some(terminal);
                        }
                        if let Err(terminal) = self.wait_for_retry_backoff(retry_deadline_ms).await
                        {
                            return Some(terminal);
                        }
                        match self
                            .retry_frozen_model_turn(
                                retry_number,
                                retry_delay_ms,
                                &mut next_request_ordinal,
                            )
                            .await
                        {
                            Ok(retry_invocation) => {
                                invocation = retry_invocation;
                                continue;
                            }
                            Err(terminal) => return Some(terminal),
                        }
                    }

                    return Some(Terminal::Failed {
                        failure: AttemptFailure::Model { error },
                    });
                }
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn complete_turn(
        &mut self,
        assistant_message_id: MessageId,
        assembler: ModelEventAssembler,
    ) -> Option<Terminal> {
        let mut turn_assembly = match assembler.finish() {
            Ok(assembly) => assembly,
            Err(error) => {
                return Some(Terminal::Failed {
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
            if let crate::message::types::AssistantContentBlock::Reasoning(reasoning) = block {
                reasoning.origin.clone_from(&origin);
            }
        }
        self.pending_fresh_inbound = None;
        let reported_usage = turn_assembly.usage;
        let Some(request_id) = self.last_request_id.clone() else {
            return Some(Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::ContractViolation {
                        message: "a model stream completed with no started request".to_owned(),
                    },
                },
            });
        };
        let Some(owner) = self.exact_started_request_owner(&request_id) else {
            return Some(Terminal::Failed {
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
        let forbidden_action = self.logical_step.report_only()
            && !turn_assembly.tool_calls.is_empty()
            && !(self.workflow_output.is_some()
                && turn_assembly.tool_calls.len() == 1
                && turn_assembly.tool_calls[0].name
                    == crate::runtime::workflow::WORKFLOW_OUTPUT_TOOL_NAME);
        if (self.workflow_output.is_some() || forbidden_action)
            && let Err(error) = self.commit_publication_terminal()
        {
            return Some(Terminal::Failed {
                failure: AttemptFailure::Runtime { error },
            });
        }
        if let Some(terminal) = self.logical_step.expired() {
            return Some(terminal);
        }
        if forbidden_action {
            return Some(Terminal::ActivationExhausted);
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
        let has_tool_calls = !turn_assembly.tool_calls.is_empty();
        if let Err(error) = self.state.model_finished(has_tool_calls) {
            return Some(Terminal::Failed {
                failure: AttemptFailure::Runtime { error },
            });
        }
        if let Some(workflow_output) = self.workflow_output.clone() {
            let protocol_calls = turn_assembly
                .tool_calls
                .iter()
                .filter(|call| call.name == crate::runtime::workflow::WORKFLOW_OUTPUT_TOOL_NAME)
                .collect::<Vec<_>>();
            if !protocol_calls.is_empty() {
                if self.cancellation.is_cancelled() {
                    let reason = self.cancellation.reason();
                    let _ = workflow_output.cancel(reason);
                    return Some(Terminal::Cancelled { reason });
                }
                let truncated = finish_reason == crate::model::finish::ModelFinishReason::Length;
                if protocol_calls.len() != 1 || turn_assembly.tool_calls.len() != 1 {
                    let malformed_batch = truncated
                        || turn_assembly
                            .tool_calls
                            .iter()
                            .all(|call| self.is_malformed_call(call));
                    self.reject_workflow_output_turn(
                        "workflow_output must be the sole tool-shaped call in an Assistant turn",
                        true,
                    );
                    if malformed_batch {
                        return self.count_malformed_tool_batch();
                    }
                    self.malformed_tool_batches = 0;
                    return None;
                }
                let malformed = if truncated {
                    Some("workflow_output was not committed: the response hit the output token limit, so its value may be truncated. Call workflow_output again with the complete value.".to_owned())
                } else {
                    protocol_calls[0]
                        .arguments_error
                        .as_ref()
                        .map(|error| format!("workflow_output was not committed: {error}"))
                };
                if let Some(feedback) = malformed {
                    self.reject_workflow_output_turn(&feedback, true);
                    return self.count_malformed_tool_batch();
                }
                self.malformed_tool_batches = 0;
                match workflow_output.submit(protocol_calls[0].arguments.clone()) {
                    crate::runtime::workflow::WorkflowOutputSubmission::Committed => {
                        self.retire_continuation();
                        self.logical_step.current_input = None;
                        if let Err(error) = self.state.tools_finished() {
                            return Some(Terminal::Failed {
                                failure: AttemptFailure::Runtime { error },
                            });
                        }
                        self.emit(RuntimeEvent::TurnCompleted);
                        return Some(Terminal::Completed { finish_reason });
                    }
                    crate::runtime::workflow::WorkflowOutputSubmission::Invalid(feedback) => {
                        self.reject_workflow_output_turn(&feedback, true);
                        return None;
                    }
                    crate::runtime::workflow::WorkflowOutputSubmission::Stale => {
                        self.reject_workflow_output_turn(
                            "workflow_output arrived after the AgentRun terminal state",
                            true,
                        );
                        return None;
                    }
                }
            }
            if !has_tool_calls {
                if self.cancellation.is_cancelled() {
                    let reason = self.cancellation.reason();
                    let _ = workflow_output.cancel(reason);
                    return Some(Terminal::Cancelled { reason });
                }
                if let Err(terminal) = self.check_activation_budget() {
                    return Some(terminal);
                }
                match self.store.consume_workflow_correction() {
                    Ok(true) => {}
                    Ok(false) => {
                        return Some(Terminal::Failed {
                            failure: AttemptFailure::Runtime {
                                error: RuntimeError::MissingWorkflowOutput,
                            },
                        });
                    }
                    Err(error) => {
                        return Some(self.durable_failure_terminal(
                            "consume workflow output correction",
                            &error,
                        ));
                    }
                }
                self.malformed_tool_batches = 0;
                self.reject_workflow_output_turn(
                    "Workflow Agent execution must terminate with workflow_output(value), not ordinary Assistant text",
                    false,
                );
                return None;
            }
        }
        let preflight =
            match self.preflight_tool_calls(&turn_assembly.tool_calls, None, &finish_reason) {
                Ok(outcomes) => outcomes,
                Err(error) => {
                    return Some(Terminal::Failed {
                        failure: AttemptFailure::Runtime { error },
                    });
                }
            };
        let malformed_batch = has_tool_calls
            && (finish_reason == crate::model::finish::ModelFinishReason::Length
                || turn_assembly
                    .tool_calls
                    .iter()
                    .zip(&preflight)
                    .all(|(call, outcome)| malformed_call(call, outcome)));
        if !malformed_batch {
            self.malformed_tool_batches = 0;
        }
        if !has_tool_calls && self.cancellation.is_cancelled() {
            return Some(Terminal::Cancelled {
                reason: self.cancellation.reason(),
            });
        }
        let occurrences = if has_tool_calls {
            turn_assembly
                .content
                .iter()
                .enumerate()
                .filter(|(_, block)| matches!(block, AssistantContentBlock::ToolCall(_)))
                .map(|(index, _)| {
                    ToolCallOccurrenceRef::new(
                        assistant_message_id.clone(),
                        ContentBlockIndex::new(
                            u32::try_from(index).expect("canonical block index"),
                        ),
                    )
                })
                .collect()
        } else {
            Vec::new()
        };
        let hooks = self
            .freeze_tool_hooks(&assistant_message_id, &preflight)
            .await;
        if let Some(terminal) = self.logical_step.expired() {
            return Some(terminal);
        }
        let mut slots = Self::tool_slots(turn_assembly.tool_calls, preflight);
        let start_tools = self.admit_auto_tools(&mut slots, &hooks);
        let stop = if has_tool_calls {
            None
        } else {
            self.plan_stop(&assistant_message_id, &turn_assembly.content)
                .await
        };
        let boundary = match self.commit_assistant_message(
            &assistant_message_id,
            turn_assembly.content,
            &start_tools,
            hooks.pre.as_ref(),
            stop.as_ref(),
        ) {
            Ok(boundary) => boundary,
            Err(error) => {
                return Some(self.commit_failure_terminal(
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
                .ledger()
                .get(&assistant_message_id)
                .expect("accepted Assistant is committed");
            Some(crate::runtime::continuation::AcceptedOutputContinuationSource::from_accepted_output(
                input.snapshot.request_id.clone(), &self.request.conversation_id,
                input.request.input().messages.semantic_fingerprint(), output,
            ).expect("canonical accepted output is Assistant"))
        } else {
            None
        };
        if stop.is_some() {
            match self.store.stop_boundary() {
                Ok(Some(boundary))
                    if boundary.state == crate::durable::hooks::StopBoundaryState::PendingHooks =>
                {
                    return self.run_stop_boundary(boundary, false).await;
                }
                Ok(_) => {}
                Err(error) => {
                    return Some(self.durable_failure_terminal("read Stop boundary", &error));
                }
            }
        }
        if !has_tool_calls {
            return if boundary.expect("no-tool output commits its native boundary") {
                None
            } else {
                Some(Terminal::Completed { finish_reason })
            };
        }

        self.finish_tool_turn(slots, occurrences, hooks, malformed_batch)
            .await
    }

    async fn resume_tools(
        &mut self,
        batch: crate::runtime::recovery::RecoveredToolBatch,
    ) -> Option<Terminal> {
        use crate::message::types::MessageBlock;
        use crate::runtime::recovery::RecoveredToolPhase;
        if let Err(terminal) = self.check_activation_budget() {
            return Some(terminal);
        }
        let owner = batch.assistant;
        let turn = batch.turn;
        let (completed, post) = match batch.phase {
            RecoveredToolPhase::Open(results, post) => (results, post),
            RecoveredToolPhase::HandedOver { binding } => {
                self.turn = turn;
                if self.script_binding().as_ref() != Ok(&binding) {
                    return Some(self.durable_failure_terminal(
                        "script continuation environment changed",
                        &owner,
                    ));
                }
                let post = match self.store.read_hook_occurrence(&format!("{owner}:post")) {
                    Ok(post) => post,
                    Err(error) => {
                        return Some(self.durable_failure_terminal("read post-tool plan", &error));
                    }
                };
                if let Err(error) = self.run_post_hooks(post.as_ref()).await {
                    return Some(
                        self.durable_failure_terminal("settle post-tool observers", &error),
                    );
                }
                self.next_turn_started = true;
                return self.safe_boundary_drain(false).err();
            }
        };
        let Some(MessageBlock::Assistant(assistant)) = self.conversation.ledger().get(&owner)
        else {
            return Some(self.durable_failure_terminal("missing original Assistant", &owner));
        };
        let mut calls = Vec::new();
        let mut occurrences = Vec::new();
        for (index, block) in assistant.content.iter().enumerate() {
            if let AssistantContentBlock::ToolCall(call) = block {
                calls.push(call.clone());
                occurrences.push(ToolCallOccurrenceRef::new(
                    assistant.id.clone(),
                    ContentBlockIndex::new(u32::try_from(index).expect("block index")),
                ));
            }
        }
        self.turn = turn;
        if let Err(error) = self.state.model_finished(true) {
            return Some(Terminal::Failed {
                failure: AttemptFailure::Runtime { error },
            });
        }
        let preflight = match self.preflight_tool_calls(
            &calls,
            Some(&occurrences),
            &crate::model::finish::ModelFinishReason::ToolCalls,
        ) {
            Ok(outcomes) => outcomes,
            Err(error) => {
                return Some(Terminal::Failed {
                    failure: AttemptFailure::Runtime { error },
                });
            }
        };
        let mut slots = Self::tool_slots(calls, preflight);
        for slot in &mut slots {
            slot.resume(&completed);
        }
        let hooks = match self.recover_tool_hooks(&owner, post) {
            Ok(hooks) => hooks,
            Err(error) => {
                return Some(self.durable_failure_terminal("restore tool hook receipts", &error));
            }
        };
        self.finish_tool_turn(slots, occurrences, hooks, false)
            .await
    }

    async fn finish_tool_turn(
        &mut self,
        slots: Vec<super::tools::CallSlot>,
        occurrences: Vec<ToolCallOccurrenceRef>,
        hooks: super::tools::FrozenToolHooks,
        malformed_batch: bool,
    ) -> Option<Terminal> {
        let settled = match self.execute_tools(slots, occurrences, hooks).await {
            Ok(settled) => settled,
            Err(error) => {
                if self.cancellation.is_cancelled()
                    && matches!(error, super::terminal::CanonicalCommitError::Interaction(_))
                {
                    return Some(Terminal::Cancelled {
                        reason: self.cancellation.reason(),
                    });
                }
                return Some(
                    self.commit_failure_terminal("a tool result cannot be committed", error),
                );
            }
        };
        if self.cancellation.is_cancelled() {
            return Some(Terminal::Cancelled {
                reason: self.cancellation.reason(),
            });
        }
        if let Err(terminal) = self.run_tool_result_observations(&settled).await {
            return Some(terminal);
        }
        if let Err(error) = self.state.tools_finished() {
            return Some(Terminal::Failed {
                failure: AttemptFailure::Runtime { error },
            });
        }
        if malformed_batch && let Some(terminal) = self.count_malformed_tool_batch() {
            return Some(terminal);
        }
        self.safe_boundary_drain(false).err()
    }

    fn is_malformed_call(&self, call: &crate::tools::types::ToolCall) -> bool {
        call.arguments_error.is_some()
            || (call.name != crate::runtime::workflow::WORKFLOW_OUTPUT_TOOL_NAME
                && self
                    .tool_registry()
                    .preflight(call)
                    .is_ok_and(|outcome| malformed_call(call, &outcome)))
    }

    fn count_malformed_tool_batch(&mut self) -> Option<Terminal> {
        self.malformed_tool_batches += 1;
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

    fn reject_workflow_output_turn(&mut self, feedback: &str, had_tool_calls: bool) {
        self.workflow_output_feedback = Some(crate::runtime::subagent::bound_utf8(
            feedback.to_owned(),
            2048,
        ));
        self.retire_continuation();
        self.logical_step.current_input = None;
        if had_tool_calls {
            let _ = self.state.tools_finished();
        }
        self.emit(RuntimeEvent::TurnCompleted);
    }

    pub(super) fn retire_continuation(&mut self) {
        self.pending_continuation = None;
        self.continuation_source = None;
        self.continuation_owner = None;
    }

    pub(super) fn stage_step(&mut self, batch: crate::runtime::inbound::InboundBatch) {
        let ids: Vec<MessageId> = batch
            .items()
            .iter()
            .map(|item| item.message().id.clone())
            .collect();
        self.active_input_wave_ids.clone_from(&ids);
        self.pending_fresh_inbound =
            Some(FreshInboundTurn::new(ids).expect("selected step has unique inputs"));
        self.staged_inbound = Some(super::StagedInbound::Step(batch));
    }

    fn refresh_staged_inbound(&mut self) -> Result<bool, Terminal> {
        let staged = self.staged_inbound.as_ref().expect("stale staged input");
        let mailbox = self.tool_runtime.mailbox();
        let current = match staged {
            super::StagedInbound::Step(_) => mailbox
                .select_steering_batch()
                .map(|batch| batch.map(super::StagedInbound::Step)),
            super::StagedInbound::Initial(_) => mailbox
                .select_idle_batch()
                .map(|batch| batch.map(super::StagedInbound::Initial)),
        }
        .map_err(|error| self.durable_failure_terminal("read changed pending input", &error))?;
        let Some(current) = current else {
            if let Some(super::StagedInbound::Initial(batch)) = &mut self.staged_inbound {
                batch.items.clear();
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
            .items()
            .iter()
            .map(|item| item.message().id.clone())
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
        adopted: crate::runtime::inbound::AdoptedInbound,
    ) -> bool {
        let adoption = adopted.adoption;
        let canonical_receipts = adopted.canonical_receipts;
        let adopted = adopted.items;
        if adopted.is_empty() {
            return false;
        }
        let prepared: Vec<_> = adopted
            .iter()
            .map(|item| {
                self.conversation
                    .prepare_commit(&crate::durable::canonical_block(item.message()))
                    .expect("adopted identity was validated under exclusive ownership")
            })
            .collect();
        let fresh = FreshInboundTurn::new(
            adopted
                .iter()
                .map(|item| item.message().id.clone())
                .collect(),
        )
        .expect("nonempty ordered committed identities");
        for ((commit, _item), receipt) in
            prepared.into_iter().zip(&adopted).zip(&canonical_receipts)
        {
            let block = commit.message().clone();
            self.conversation.install_prepared(commit);
            if let Some(observer) = self.observer {
                observer.observe_committed(&self.request.attempt_id, &block, receipt);
            }
        }
        if let (Some(observer), Some(adoption)) = (self.observer, adoption.as_ref()) {
            observer.observe_event(
                &self.request.attempt_id,
                &adoption.event,
                adoption.sequence,
                adoption.tool_occurrence.as_ref(),
                adoption
                    .observation
                    .as_ref()
                    .and_then(|ephemeral| ephemeral.get::<NativeObservationBatch>()),
            );
        }
        self.active_input_wave_ids = fresh.message_ids().to_vec();
        self.pending_fresh_inbound = Some(fresh);
        true
    }

    fn safe_boundary_drain(&mut self, terminal_boundary: bool) -> Result<bool, Terminal> {
        let owner = self.tool_runtime.mailbox().steering.clone();
        let mut gate = owner.lock().expect("steering admission");
        let result = self.drain_steering();
        if (result.is_err() || (terminal_boundary && matches!(result, Ok(false))))
            && gate.active.as_ref() == Some(&self.request.attempt_id)
        {
            gate.open = false;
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
        for item in batch.items() {
            let block = crate::durable::canonical_block(item.message());
            match self.conversation.prepare_commit(&block) {
                Ok(_) => {}
                Err(error) => {
                    return Err(Terminal::Failed {
                        failure: AttemptFailure::Runtime {
                            error: RuntimeError::ContractViolation {
                                message: format!(
                                    "a drained inbound message cannot be prepared: {error}"
                                ),
                            },
                        },
                    });
                }
            }
        }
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
    call: &crate::tools::types::ToolCall,
    outcome: &crate::tools::PreflightOutcome,
) -> bool {
    call.arguments_error.is_some()
        || matches!(outcome, crate::tools::PreflightOutcome::Undeclared { .. })
}

#[cfg(test)]
mod tests;

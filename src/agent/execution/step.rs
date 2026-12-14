//! The primary execution loop and its logical-step lifecycle: the attempt
//! loop, one logical model step with its retry state machine, turn
//! completion (P -> U -> C ordering, Workflow terminal protocol, tool
//! dispatch), and the mailbox safe boundary between turns.

use super::recovery::SemanticGenerationRecovery;
use super::recovery::{SemanticGenerationAnomaly, transient_retry_delay_ms};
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

/// The working set of one logical primary step: everything that is reset
/// together when the next logical step begins and reused by every actual
/// request (initial, transient retry, overflow or corrective retry) of the
/// current one.
pub(super) struct LogicalStep {
    /// Every compaction entry for this logical step shares the original finite budget.
    pub(super) compaction_budget: Option<crate::context::compaction_budget::CompactionBudget>,
    /// The candidate already found inadmissible at the current request boundary.
    pub(super) deferred_compaction: Option<crate::runtime::identity::CompactionOperationId>,
    /// Workflow correction frozen for this logical generation, including recovery versions.
    pub(super) frozen_workflow_feedback: Option<String>,
    /// The semantic-generation recovery state of the current logical model
    /// step: its one spent corrective-generation budget, shared by every
    /// anomaly class, and — while a corrective generation is pending — the
    /// one bounded corrective hint every actual request of that generation
    /// carries.
    ///
    /// This is noncanonical request-only state. It is frozen into the exact
    /// `RequestSnapshot` of every actual request that used it — durable
    /// audit evidence, so a historical request stays byte-for-byte
    /// reconstructible — but it never enters canonical Assistant/User
    /// history and never survives the corrective generation as semantic
    /// context. The discarded generation itself is never stored here at
    /// all.
    pub(super) semantic_recovery: SemanticGenerationRecovery,
    /// The transient accepted context for the current admitted logical model
    /// step. It is retained across every actual-request retry and discarded
    /// only when the next logical step begins.
    pub(super) accepted_context: Option<AcceptedContext>,
    /// Latest authorized immutable semantic version of the current logical generation.
    pub(super) current_input: Option<Box<FrozenLogicalInput>>,
    /// The current logical generation's accepted Context identities, exactly once.
    pub(super) context_ids: Vec<MessageId>,
    /// The last request identity that durably crossed model start in the
    /// current logical step. It identifies the owner of provider feedback.
    pub(super) last_started_request: Option<RequestIdentity>,
    /// A terminal can only be recorded after any active publication settles.
    pub(super) terminal_commit_state: TerminalCommitState,
}

impl LogicalStep {
    /// A fresh logical step carrying the Workflow correction frozen for it.
    pub(super) fn begin(frozen_workflow_feedback: Option<String>) -> Self {
        Self {
            frozen_workflow_feedback,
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
/// The selected terminal is immutable while the runtime finishes optional
/// observations. Only this value can publish it and return conversation ownership.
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
        // Keep the retained frozen working set off each caller's async stack.
        Box::pin(async move { self.run_to_settlement().await.publish() })
    }

    /// Return the frozen outcome to the conversation runtime before publication.
    /// The Agent Loop does not own Git/filesystem observation work.
    pub(crate) fn run_to_settlement(
        self,
    ) -> futures_util::future::BoxFuture<'a, SettledExecution<'a>> {
        Box::pin(self.run_owned())
    }

    /// Resolve native task provenance after the Attempt start has committed.
    fn bind_permission_task(&mut self) {
        // Opening-input attribution requires the now-committed AttemptStarted.
        if self.durable_failure.is_none() {
            // A recovered adoption is a candidate for this request, not a
            // replacement for the last committed task until request start.
            let inherited = self
                .recovered_permission_task_message
                .take()
                .or_else(|| self.committed_permission_task_message.clone());
            let opening = self
                .store
                .presentation_frontier()
                .and_then(|through| self.store.attempt_prompt(&self.request.attempt_id, through))
                .and_then(|opening| {
                    let Some(id) = opening else {
                        return Ok(inherited);
                    };
                    if inherited.is_none() {
                        return Ok(Some(id));
                    }
                    let messages = self.store.load_messages(std::slice::from_ref(&id))?;
                    // Match safe-boundary adoption and reconstruction: a new
                    // Human task replaces the previous task; Agent input may
                    // establish an initial task but never erase an existing one.
                    if matches!(
                        messages.first(),
                        Some(crate::message::MessageBlock::User(message))
                            if message.id == id
                                && message.kind == crate::message::InboundKind::Message
                                && message.source == crate::message::UserSource::Human
                    ) {
                        Ok(Some(id))
                    } else {
                        Ok(inherited)
                    }
                });
            match opening.and_then(|id| {
                let Some(id) = id else { return Ok(None) };
                let messages = self.store.load_messages(std::slice::from_ref(&id))?;
                let task = messages
                    .first()
                    .filter(|message| message.id() == &id)
                    .and_then(crate::runtime::permission::PermissionTaskEvidence::canonical)
                    .ok_or_else(|| {
                        crate::durable::ConversationStoreError::InvalidReference(
                            "native permission task does not name an ordinary canonical input"
                                .into(),
                        )
                    })?;
                Ok(Some(std::sync::Arc::new(task)))
            }) {
                Ok(task) => self.permission_task = task,
                Err(error) => {
                    self.durable_failure =
                        Some(format!("native permission task read failed: {error}"));
                }
            }
        }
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
            // The attempt's explicit fresh inbound trigger is pending until
            // the first successful model invocation observes it. A pure
            // continuation attempt has no pending trigger: the trigger makes
            // the execution mode explicit.
            self.pending_fresh_inbound = match &self.request.initial_turn_trigger {
                InitialTurnTrigger::FreshInbound(fresh) => Some(fresh.clone()),
                InitialTurnTrigger::Continuation => None,
            };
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
                // Generic Agent Loop cancellation checkpoint:
                // observable cancellation is checked before every model
                // turn begins — the first turn, every continuation
                // after a foreground tool turn, and every continuation
                // caused by a drained inbound batch. This is an
                // intentional pre-1.0 Agent Loop contract refinement:
                // mailbox attachment, mailbox contents, the context
                // runtime, and the provider protocol do not control
                // generic cancellation timing. When cancellation wins
                // here, no `TurnStarted`, no `ModelRequestStarted`, and
                // no adapter invocation happen for the next turn.
                //
                // The check never replaces a terminal outcome already
                // selected at a mailbox safe boundary: a successful
                // no-tool turn whose empty mailbox snapshot settled the
                // attempt as Completed exits this loop before the check
                // runs again, so a later cancellation or enqueue never
                // reopens or reclassifies the completed attempt.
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
                } // TEST-ONLY continuation boundary: the previous turn is
                // structurally complete (every tool result and every
                // mailbox drain/append of that turn is done) and the
                // loop is about to check cancellation again before the
                // next model turn. Tests park here to make cancellation
                // observable deterministically between turns.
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
        }; // A pre-cancelled or uninitializable attempt never begins a turn, but
        // still records its own admission before the terminal. Normal first
        // turns consume this candidate in the fixed two-event transaction.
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

    /// Executes one turn and settles its publication stream exactly once.
    ///
    /// Canonical acceptance settles the stream in the compound commit.
    /// Other exits retire any stream still open.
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

    /// Executes one turn: one model request, its tool calls, and their
    /// results. Returns the terminal outcome when the attempt settled.
    #[allow(clippy::too_many_lines)] // one explicit logical-step retry state machine
    async fn run_turn_body(&mut self, attempt: Option<RuntimeEventEnvelope>) -> Option<Terminal> {
        self.turn += 1;
        // A new logical primary step gets one fresh assembly generation. Every
        // actual request of that step — initial, transient retry, or
        // post-compaction retry — consumes the one shared request ordinal
        // below. Retries never re-enter dynamic context admission.
        // The semantic corrective-generation budget, any unresolved corrective
        // hint, the frozen input, and the terminal readiness of
        // the step that just ended are all replaced here, so none of them may
        // cross this boundary.
        self.logical_step = LogicalStep::begin(self.workflow_output_feedback.take());
        self.context_runtime.engine.clear_media();
        // The semantic corrective-generation budget and any unresolved
        // corrective hint are semantic state of the step that just ended, so
        // neither may cross this boundary.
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
        } else if !std::mem::take(&mut self.next_turn_started) && self.staged_inbound.is_none() {
            self.emit(RuntimeEvent::TurnStarted);
        }
        if let Some(message) = self.durable_failure.clone() {
            return Some(Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::DurableStore { message },
                },
            });
        }

        let mut next_request_ordinal = 0_u32;
        let mut transient_retries = 0_u32;
        let mut overflow_retries = 0_u32;
        let permission_task = self.permission_task.clone();
        let started = loop {
            let prepared = match self.prepare_model_turn(next_request_ordinal).await {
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
                    // The semantic generation boundary. This stream produced
                    // a canonical model outcome, so a corrective generation —
                    // if this was one — has resolved and its hint must not
                    // reach the tool-result continuation that follows.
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

                    // A semantic generation anomaly — a malformed tool
                    // proposal, a degenerate channel, an exhausted
                    // generation budget — is a model-generation defect, not
                    // a transport defect: the physical generation is
                    // discarded whole and the same logical step gets one
                    // corrective *generation*, carrying bounded corrective
                    // context. The three classes share this one budget, so a
                    // second anomaly of any class terminates the step. The
                    // budget and the corrective context are owned together
                    // by the logical step (`SemanticGenerationRecovery`), so
                    // they can neither reset nor be reset by the transient
                    // and overflow budgets tracked alongside them — and an
                    // actual-request retry inside the corrective generation
                    // is not a second authorization.
                    if let Some(anomaly) = SemanticGenerationAnomaly::classify(&error)
                        && self
                            .logical_step
                            .semantic_recovery
                            .authorize(anomaly, error.message.clone())
                    {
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

                    // Context overflow has its own semantic recovery boundary:
                    // estimator correction, compaction, fit validation, then
                    // one new frozen request state. It does not reset or
                    // consume the generic transient budget.
                    if error.kind == ModelErrorKind::ContextWindowExceeded
                        && overflow_retries < MAX_CONTEXT_OVERFLOW_RETRIES_PER_MODEL_TURN
                    {
                        overflow_retries += 1;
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

                    if error.kind != ModelErrorKind::ContextWindowExceeded
                        && error.retry_disposition
                            == crate::model::error::ModelRetryDisposition::Transient
                        && transient_retries < MAX_TRANSIENT_MODEL_RETRIES_PER_LOGICAL_STEP
                    {
                        transient_retries += 1;
                        let retry_number = next_request_ordinal;
                        let retry_delay_ms =
                            transient_retry_delay_ms(transient_retries, error.retry_after_ms);
                        // Freeze the absolute deadline BEFORE the schedule
                        // commits: once `ModelRetryScheduled` is durable, its
                        // committed delay and the backoff deadline are one
                        // atomic fact, so a clock advance ordered after the
                        // commit always covers the deadline.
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

    /// Settles one completed model stream: assembly, usage folding,
    /// continuation retention, message commit, tool execution, and the
    /// turn-completion event. Returns the terminal outcome when the attempt
    /// settled.
    #[allow(clippy::too_many_lines)] // One model completion and owner settlement path.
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
        // The pending fresh inbound turn is consumed by the first successful
        // model invocation, including a successful ToolCalls response: the
        // model has already observed the inbound turn, so the following
        // tool-only continuation carries no Agent Status unless a new
        // mailbox batch is drained later.
        self.pending_fresh_inbound = None;
        // The model request completion is reported with the canonical
        // final usage: the terminal event's reported usage, else the
        // latest usage update, never a sum of snapshots.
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
        // P: the provider outcome of this exact request becomes durable.
        // This downstream copy is derived only after canonical assembly has
        // validated and retained the event's terminal fact.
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
        // Workflow output belongs to its separate owner. Preserve its prepared
        // provider/publication facts before invoking that owner's transaction.
        if self.workflow_output.is_some()
            && let Err(error) = self.commit_publication_terminal()
        {
            return Some(Terminal::Failed {
                failure: AttemptFailure::Runtime { error },
            });
        }
        // A provider-reported input measurement is authoritative for the
        // exact projection the completed request used, and remains
        // authoritative for the prefix it covers of every request context
        // that extends it. Both facts travel with the measurement; the
        // engine decides which one applies.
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
        // A Workflow-owned Agent has one reserved terminal protocol. It is
        // handled before ordinary Tool Plane preflight so a provider-shaped
        // `workflow_output` call can never acquire a ToolExecutionId, reach
        // an executor, or create a ToolResult. A mixed or duplicate turn is
        // rejected as one structural unit: no ordinary side effect and no
        // output commit are allowed from that turn.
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
                self.malformed_tool_batches = 0;
                // Ordinary final Assistant text is not a successful
                // Workflow Agent result. Keep the AgentRun alive for a
                // normal corrective model turn, carrying only bounded
                // request-time feedback; no assistant text enters history.
                self.reject_workflow_output_turn(
                    "Workflow Agent execution must terminate with workflow_output(value), not ordinary Assistant text",
                    false,
                );
                return None;
            }
        }
        // M5 preflight boundary: every model-issued tool call of the turn
        // must resolve structurally (registry identity, execution-policy
        // resolution, runtime metadata extraction, business argument
        // validation) before the Assistant message is committed. An impossible
        // canonical identity mismatch is a runtime/model-stream contract
        // failure and the Assistant message is never committed. Unusable
        // argument text, an undeclared tool, a length-truncated turn, and a
        // business JSON Schema violation are normal rejected result slots and
        // do not fail the attempt.
        let preflight = match self.preflight_tool_calls(&turn_assembly.tool_calls, &finish_reason) {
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
        let preflight = match self
            .preflight_tool_calls(&calls, &crate::model::finish::ModelFinishReason::ToolCalls)
        {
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
        // The entire tool-result batch is structurally settled exactly once
        // inside `execute_tools` before this point returns: every logical
        // call of the committed batch receives exactly one canonical
        // attempt-facing result slot, committed in original model call
        // order. Attempt cancellation can still settle the attempt as
        // cancelled after the structurally complete result batch is
        // committed; no next model turn starts after cancellation.
        let settled = match self.execute_tools(slots, occurrences, hooks).await {
            Ok(settled) => settled,
            Err(error) => {
                // Cancellation may win only over deferred Interaction failures
                // (for example ControlLost after a committed sibling batch). Durable
                // and conversation commit errors must still record through
                // `commit_failure_terminal` so the coordinator keeps the
                // durable-authority failure.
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
        // Cancellation observed before the observation phase begins wins
        // immediately: the batch is already structurally settled, so there is
        // no useful deferred model context to produce and no observation runs.
        if self.cancellation.is_cancelled() {
            return Some(Terminal::Cancelled {
                reason: self.cancellation.reason(),
            });
        }
        // The immutable tool-result observation pass runs only here, after
        // the complete owning batch is structurally settled. Observer failure
        // therefore cannot split the batch or prevent a committed Assistant
        // tool-call message from receiving its complete canonical result
        // batch.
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
        // Safe boundary after a structurally complete tool turn: every
        // foreground call of the turn executed and every ToolMessage was
        // committed before this point. One finite mailbox drain may attach
        // an inbound batch to the continuation; the drain never splits the
        // tool-result batch.
        self.safe_boundary_drain(false).err()
    }

    /// Whether one call of a Workflow turn could not run in any batch: its
    /// argument text was unusable, or it names no declared tool. The reserved
    /// `workflow_output` call is declared by the Workflow owner, not the
    /// registry, so only its argument text decides.
    fn is_malformed_call(&self, call: &crate::tools::types::ToolCall) -> bool {
        call.arguments_error.is_some()
            || (call.name != crate::runtime::workflow::WORKFLOW_OUTPUT_TOOL_NAME
                && self
                    .tool_registry()
                    .preflight(call)
                    .is_ok_and(|outcome| malformed_call(call, &outcome)))
    }

    /// Counts one settled malformed tool batch and returns the terminal once
    /// [`super::MAX_CONSECUTIVE_MALFORMED_TOOL_BATCHES`] consecutive batches
    /// could not run.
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

    /// Retains bounded request-time feedback for a Workflow Agent protocol
    /// correction and, for a tool-shaped turn, completes the Agent Loop's
    /// ordinary structural tool phase without dispatching anything.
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

    /// Relinquish native state, accepted-output provenance and its planning
    /// anchor together. This never changes canonical accepted output.
    pub(super) fn retire_continuation(&mut self) {
        self.pending_continuation = None;
        self.continuation_source = None;
        self.continuation_owner = None;
    }

    fn refresh_staged_inbound(&mut self) -> Result<bool, Terminal> {
        let watermark = self
            .staged_inbound
            .as_ref()
            .expect("stale staged input")
            .watermark();
        let current = self
            .tool_runtime
            .mailbox()
            .select_pending_batch()
            .map_err(|error| self.durable_failure_terminal("read changed pending input", &error))?;
        let batch = self.staged_inbound.as_mut().expect("stale staged input");
        batch.items = current
            .into_iter()
            .flat_map(|current| current.items)
            .filter(|item| item.sequence() <= watermark)
            .collect();
        self.pending_fresh_inbound = FreshInboundTurn::new(
            batch
                .items()
                .iter()
                .map(|item| item.message().id.clone())
                .collect(),
        )
        .ok();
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
            // Infallible: every adopted identity was validated above under
            // exclusive ownership of the conversation state.
            let block = commit.message().clone();
            self.conversation.install_prepared(commit);
            if let Some(observer) = self.observer {
                observer.observe_committed(&self.request.attempt_id, &block, receipt);
            }
        }
        // The adoption fact is published after its canonical messages, with
        // its exact Journal sequence. Trace projects it as the ledger's User
        // record, and the observation queue holds its receipt until exactly
        // this publication releases it.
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
        self.pending_fresh_inbound = Some(fresh);
        true
    }

    /// The mailbox-specific safe boundary: exactly one finite inbound
    /// snapshot after the current turn is structurally complete.
    ///
    /// This function is inbound-boundary semantics only, separate from the
    /// generic Agent Loop cancellation checkpoint (which lives in `run()`
    /// before every model turn). The conversation tool runtime owns the one
    /// canonical mailbox/durable inbox of the conversation; the loop selects
    /// and adopts exactly that boundary, so background terminal
    /// notifications always enter the same durable path the Agent Loop
    /// adopts. With no pending items the snapshot observes no state and the
    /// function returns `Ok(false)`.
    ///
    /// Cancellation wins before selection: when cancellation is already
    /// observable, no selection/adoption happens, all pending items stay
    /// durably pending, and the attempt settles cancelled. Otherwise one
    /// finite watermark is selected and atomically adopted into the durable
    /// canonical ledger, then the complete batch is appended synchronously
    /// as distinct canonical `UserMessageBlock` values in model delivery
    /// order — the batch is never partially consumed and never requeued. The
    /// whole adopted batch becomes one new [`FreshInboundTurn`] in delivery
    /// order, so the next model request receives exactly one Agent Status
    /// snapshot targeting the final adopted message in that order.
    ///
    /// Returns `Ok(true)` when one complete batch was adopted, `Ok(false)`
    /// when the snapshot observed an empty inbox, and the attempt terminal
    /// when cancellation was observable before the snapshot.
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
        // Selection freezes the finite watermark (non-destructive): an
        // acceptance that linearizes after this point can never join the
        // selected batch. A durable selection failure is a
        // durable-authority failure (Issue #63): the settled result carries
        // it to the coordinator.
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
        // Prepare the canonical transition **before** the durable adoption
        // commit: validate every fallible in-memory condition now, so the
        // post-commit installation is infallible (Finding 2). These checks
        // validate stable identities; committed receipts supply the content. A validation failure leaves
        // every item pending and adopts nothing.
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
        let adopted = mailbox
            .adopt_pending_batch(&batch, Some(self.request.attempt_id.clone()))
            .map_err(|error| {
                self.durable_failure_terminal("a selected inbound batch cannot be adopted", &error)
            })?;
        Ok(self.install_adopted_boundary(adopted))
    }
}

/// Whether one preflighted call could not run: its argument text was
/// unusable, or it names no declared tool. A batch made only of such calls
/// counts toward [`super::MAX_CONSECUTIVE_MALFORMED_TOOL_BATCHES`].
fn malformed_call(
    call: &crate::tools::types::ToolCall,
    outcome: &crate::tools::PreflightOutcome,
) -> bool {
    call.arguments_error.is_some()
        || matches!(outcome, crate::tools::PreflightOutcome::Undeclared { .. })
}

#[cfg(test)]
mod tests;

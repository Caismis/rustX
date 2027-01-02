//! Materialize a selected task. Selection has already happened in the
//! transaction which wrote the checkpoint. No decision depends on event order.
use crate::StoreError;
use crate::work::{CallState, DeferredPoll, Rebuild, RetryWait, Step, Task};
use chrono::{DateTime, Utc};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{AgentId, AttemptId, EventId, MessageId};
use rustx_kernel::Restart;
use rustx_model::error::ModelError;
use rustx_transcript::message::types::AssistantContentBlock;
use rustx_transcript::runtime::types::RuntimeClock;
use rustx_transcript::tools::types::ToolExecutionResult;

const RESTART_LIMIT: u32 = 5;

/// The Host can use the values returned directly by the writer or ask the
/// session to resolve the same values from a checkpoint after losing RAM.
pub struct Ready {
    pub goal: Option<rustx_transcript::goal::GoalRef>,
    pub attempt: AttemptId,
    pub input: Vec<MessageId>,
    pub closed_turn: u32,
    pub malformed_batches: u32,
    pub stop: Option<Box<rustx_transcript::hooks::StopBoundary>>,
    pub action: Action,
}

impl Ready {
    #[must_use]
    pub const fn begin(attempt: AttemptId, input: Vec<MessageId>) -> Self {
        Self {
            goal: None,
            attempt,
            input,
            closed_turn: 0,
            malformed_batches: 0,
            stop: None,
            action: Action::Begin,
        }
    }
}

pub enum Action {
    Begin,
    Advance,
    Prepare,
    Generation(GenerationResume),
    Tools(Box<ToolBatch>),
    AfterTools {
        anchor: rustx_transcript::durable::canonical::TranscriptCursor,
        assistant: MessageId,
        binding: Option<String>,
        post: Option<Box<crate::hooks::HookOccurrence>>,
    },
    Stop,
}

pub struct ToolBatch {
    pub order: crate::ToolOrder,
    pub assistant: rustx_transcript::message::types::AssistantMessageBlock,
    pub calls: Vec<Call>,
    pub pre: Option<String>,
    pub post: Option<Box<crate::hooks::HookOccurrence>>,
}

pub enum Call {
    NotStarted,
    Interrupted,
    Approval(std::sync::Arc<crate::wait::ApprovalWait>),
    Completed(std::sync::Arc<ToolExecutionResult>),
    Read(rustx_transcript::tools::types::ToolInvocation),
    Rejoin(Box<crate::script::Admission>),
}

pub struct GenerationResume {
    pub snapshot: Box<crate::model::snapshot::RequestSnapshot>,
    pub action: GenerationAction,
    pub correction: Option<Box<ModelError>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenerationAction {
    Rebuild {
        stage: Rebuild<Box<ModelError>>,
        poll: Option<rustx_model::stream::DeferredHandle>,
    },
    Retry {
        wait: RetryWait,
        poll: Option<rustx_model::stream::DeferredHandle>,
    },
    Poll {
        handle: rustx_model::stream::DeferredHandle,
        due_ms: i64,
    },
    Cancel(rustx_model::stream::DeferredHandle),
    Stop(rustx_model::stream::DeferredHandle),
}

impl Task {
    pub fn claim(
        self,
        store: &crate::Session,
        principal: &AgentId,
        clock: &dyn RuntimeClock,
        next_attempt: u64,
    ) -> Result<Option<Ready>, StoreError> {
        if self.cancelled && self.deferred().is_none() {
            self.close(store, clock)?;
            return Ok(None);
        }
        let mut input = Vec::new();
        let action = match &self.step {
            Step::Begin { .. } if self.attempt.is_none() => {
                // The input is already canonical. Without the original owner it
                // cannot grant a new attempt permission to act for a human.
                return Ok(Some(Ready {
                    goal: self.goal,
                    ..Ready::begin(
                        AttemptId::for_conversation(store.conversation_id(), next_attempt),
                        input,
                    )
                }));
            }
            Step::Begin { adoptions } | Step::Prepare { adoptions } => {
                if self.claim_running(store)? {
                    input = store.task_input(adoptions)?;
                    Some(if matches!(self.step, Step::Prepare { .. }) {
                        Action::Prepare
                    } else {
                        Action::Advance
                    })
                } else {
                    None
                }
            }
            Step::Stop => {
                if self.stop.is_none() {
                    return Err(StoreError::Storage("missing stop checkpoint".into()));
                }
                self.claim_running(store)?.then_some(Action::Stop)
            }
            Step::Request { .. }
            | Step::Retry { .. }
            | Step::Rebuild { .. }
            | Step::Failed { poll: Some(_) } => {
                generation(store, clock, &self)?.map(Action::Generation)
            }
            Step::Tools {
                assistant,
                pre,
                post,
            } => self
                .tools(store, principal, assistant, pre.clone(), post.clone())?
                .map(|batch| Action::Tools(Box::new(batch))),
            Step::AfterTools {
                adoptions,
                post,
                assistant,
                script,
                anchor,
            } => {
                if let Some(next) = self.restart()
                    && script.as_ref().is_none_or(|b| b.principal == *principal)
                {
                    let post = store.claim_interruption(
                        self.owner()?,
                        self.interrupted_runs,
                        next,
                        post.clone(),
                    )?;
                    input = store.task_input(adoptions)?;
                    Some(Action::AfterTools {
                        post,
                        anchor: *anchor,
                        assistant: assistant.clone(),
                        binding: script.as_ref().map(|b| b.binding.clone()),
                    })
                } else {
                    None
                }
            }
            Step::Complete | Step::Failed { .. } => None,
        };
        let Some(action) = action else {
            self.close(store, clock)?;
            return Ok(None);
        };
        Ok(Some(Ready {
            goal: self.goal,
            attempt: self
                .attempt
                .ok_or_else(|| StoreError::Storage("task has no admitted attempt".into()))?,
            input,
            closed_turn: self.closed_turn,
            malformed_batches: self.malformed_batches,
            stop: self.stop,
            action,
        }))
    }

    fn owner(&self) -> Result<&AttemptId, StoreError> {
        self.attempt
            .as_ref()
            .ok_or_else(|| StoreError::Storage("task has no admitted attempt".into()))
    }

    fn restart(&self) -> Option<u32> {
        match rustx_kernel::restart(self.interrupted_runs, RESTART_LIMIT) {
            rustx_kernel::Restart::Resume(next) => Some(next),
            rustx_kernel::Restart::Stop => None,
        }
    }

    fn claim_running(&self, store: &crate::Session) -> Result<bool, StoreError> {
        let Some(next) = self.restart() else {
            return Ok(false);
        };
        store.claim_interruption(self.owner()?, self.interrupted_runs, next, None)?;
        Ok(true)
    }

    fn tools(
        &self,
        store: &crate::Session,
        principal: &AgentId,
        assistant_id: &MessageId,
        pre: Option<String>,
        post: Option<Box<crate::hooks::HookOccurrence>>,
    ) -> Result<Option<ToolBatch>, StoreError> {
        use crate::wait::WaitOwner;
        let attempt = self.owner()?;
        let (assistant, mut order) = store.active_tool_batch(attempt, assistant_id)?;
        let mut pending = store.call_tasks()?;
        let mut calls = Vec::new();
        let mut running = false;
        let join = |call: &rustx_transcript::tools::types::ToolCall,
                    intent: &crate::work::ToolIntent| {
            intent.principal == *principal
                && intent.invocation.id.canonical_call_id() == Some(&call.id)
                && intent.invocation.tool_id == call.tool_id
                && intent.turn == self.closed_turn + 1
        };
        for block in &assistant.content {
            let AssistantContentBlock::ToolCall(call) = block else {
                continue;
            };
            let owner = order.occurrence(calls.len()).clone();

            let Some(repair) = pending.remove(&(attempt.clone(), call.id.clone())) else {
                let Some(wait) =
                    store.pending_approval(&WaitOwner::direct(attempt, &call.id, owner))?
                else {
                    calls.push(Call::NotStarted);
                    continue;
                };
                if !join(call, &wait.intent.tool) {
                    return Ok(None);
                }
                calls.push(Call::Approval(std::sync::Arc::new(wait)));
                continue;
            };
            if repair.tool_id != call.tool_id {
                return Ok(None);
            }
            let resume = match repair.state {
                CallState::Completed(published) => {
                    let result = published.result.clone();
                    order.calls[calls.len()].published = Some(published);
                    calls.push(Call::Completed(result));
                    continue;
                }
                CallState::Started(resume) => resume,
            };
            let (tool, binding) = match resume.as_deref() {
                None => {
                    calls.push(Call::Interrupted);
                    continue;
                }
                Some(crate::work::ToolResume::Read(intent)) => {
                    if !join(call, intent) {
                        return Ok(None);
                    }
                    running = true;
                    calls.push(Call::Read(intent.invocation.clone()));
                    continue;
                }
                Some(crate::work::ToolResume::Rejoin { tool, binding }) => (tool, binding),
            };
            if !join(call, tool) {
                return Ok(None);
            }
            if call.tool_id.as_str() == rustx_transcript::tools::types::CODE_MODE_TOOL_ID {
                running |= !store.script_parked(&owner, attempt)?;
            } else if !store.has_native_wait(&WaitOwner::direct(attempt, &call.id, owner))? {
                // A start without a wait cannot authorize another dispatch.
                // Other slots still own their results or replay permits.
                calls.push(Call::Interrupted);
                continue;
            }
            calls.push(Call::Rejoin(Box::new(crate::script::Admission {
                attempt: attempt.clone(),
                tool: tool.clone(),
                binding: binding.clone(),
            })));
        }

        if running && !self.claim_running(store)? {
            return Ok(None);
        }
        Ok(Some(ToolBatch {
            order,
            assistant,
            calls,
            pre,
            post,
        }))
    }
}

fn correction_input(
    store: &crate::Session,
    state: &Task,
) -> Result<Option<Box<ModelError>>, StoreError> {
    match state.step {
        Step::Request { correction, .. }
        | Step::Retry { correction, .. }
        | Step::Rebuild { correction, .. }
            if !state.cancelled =>
        {
            correction
        }
        _ => None,
    }
    .map(|seq| store.failed_generation(seq))
    .transpose()
}

fn rebuild_input(
    store: &crate::Session,
    stage: &Rebuild<u64>,
) -> Result<Rebuild<Box<ModelError>>, StoreError> {
    Ok(match stage {
        Rebuild::Corrective => Rebuild::Corrective,
        Rebuild::Compact(sequence) => Rebuild::Compact(store.failed_generation(*sequence)?),
        Rebuild::Activate => Rebuild::Activate,
        Rebuild::Prepared => Rebuild::Prepared,
    })
}

fn generation(
    store: &crate::Session,
    clock: &dyn RuntimeClock,
    state: &Task,
) -> Result<Option<GenerationResume>, StoreError> {
    let stopped = state.cancelled;
    let attempt = state.owner()?;
    let request_id = state
        .request
        .as_ref()
        .ok_or_else(|| StoreError::Storage("missing request task input".into()))?;
    let snapshot = store.load_request_snapshot(request_id)?;
    let identity = &snapshot.identity;
    let Ok(turn) = identity.turn.as_str().parse::<u32>() else {
        return Ok(None);
    };
    if turn == 0 || identity.attempt_id != *attempt || identity.retry_number == u32::MAX {
        return Ok(None);
    }
    let correction = correction_input(store, state)?;
    let poll = match state.deferred() {
        Some(DeferredPoll::Waiting { handle, due_ms }) if !stopped => {
            return Ok(Some(GenerationResume {
                snapshot: Box::new(snapshot),
                correction,
                action: GenerationAction::Poll {
                    handle: handle.clone(),
                    due_ms: *due_ms,
                },
            }));
        }
        Some(DeferredPoll::Waiting { handle, .. } | DeferredPoll::Fetching(handle)) => {
            Some(handle.clone())
        }
        None => None,
    };
    if let Step::Rebuild { ref stage, .. } = state.step
        && !stopped
    {
        if !state.claim_running(store)? {
            return Ok(None);
        }
        return Ok(Some(GenerationResume {
            snapshot: Box::new(snapshot),
            correction,
            action: GenerationAction::Rebuild {
                stage: rebuild_input(store, stage)?,
                poll,
            },
        }));
    }
    let parked_retry = state.retry();
    let claim = rustx_kernel::claim_due(state.interrupted_runs, RESTART_LIMIT);
    let Some(backoff) = crate::stream::Backoff::next(
        identity.retry_number,
        snapshot.transient_retries,
        snapshot.max_retries.unwrap_or(0),
        parked_retry.map(|wait| wait.delay_ms),
        poll.is_some(),
    )
    .filter(|_| !stopped && claim != Restart::Stop && !matches!(state.step, Step::Failed { .. })) else {
        let cleanup_limit = RESTART_LIMIT + u32::from(parked_retry.is_some());
        let (Some(handle), Restart::Resume(next)) = (
            poll,
            rustx_kernel::claim_due(state.interrupted_runs, cleanup_limit),
        ) else {
            return Ok(None);
        };
        store.claim_interruption(attempt, state.interrupted_runs, next, None)?;
        return Ok(Some(GenerationResume {
            snapshot: Box::new(snapshot),
            correction,
            action: if stopped {
                GenerationAction::Stop(handle)
            } else {
                GenerationAction::Cancel(handle)
            },
        }));
    };
    let now = clock.now();
    let delay_ms = backoff.delay_ms;
    let due_ms = parked_retry.map_or_else(
        || {
            now.timestamp_millis()
                .saturating_add(i64::try_from(delay_ms).unwrap())
        },
        |wait| wait.due_ms,
    );
    if parked_retry.is_none() {
        store.schedule_interrupted_retry(interrupted_retry(store, identity, now, backoff))?;
    } else if let Restart::Resume(next) = claim
        && due_ms <= now.timestamp_millis()
    {
        store.claim_interruption(attempt, state.interrupted_runs, next, None)?;
        crate::process_death::reach("after:restart_retry_claim");
    }
    Ok(Some(GenerationResume {
        snapshot: Box::new(snapshot),
        correction,
        action: GenerationAction::Retry {
            wait: RetryWait { due_ms, delay_ms },
            poll,
        },
    }))
}

fn interrupted_retry(
    store: &crate::Session,
    identity: &rustx_model::snapshot::RequestIdentity,
    now: DateTime<Utc>,
    backoff: crate::stream::Backoff,
) -> crate::stream::FailedRequest {
    use rustx_model::error::{ModelError, ModelErrorKind, ModelRetryDisposition};
    use rustx_model::snapshot::ModelRequestOwner;
    let failure = RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(""),
        sequence: 0,
        conversation_id: store.conversation_id().clone(),
        attempt_id: Some(identity.attempt_id.clone()),
        turn_id: Some(identity.turn.clone()),
        timestamp: now,
        event: RuntimeEvent::ModelRequestFailed {
            owner: ModelRequestOwner::Agent {
                identity: identity.clone(),
            },
            request_id: identity.request_id(),
            usage: None,
            generation: None,
            error: ModelError {
                kind: ModelErrorKind::Transport,
                message: "Connection interrupted by restart. The provider outcome is unknown."
                    .into(),
                retry_disposition: ModelRetryDisposition::Transient,
                retry_after_ms: None,
                provider_code: None,
                context_overflow: None,
                malformed_tool_proposal: None,
                timeout_phase: None,
                generation: None,
            },
        },
    };
    crate::stream::FailedRequest::new(failure, crate::stream::AfterFailure::Backoff(backoff))
}

//! Tool execution of one committed Assistant tool-call batch: preflight,
//! pre-tool decisions, deterministic sequential/parallel scheduling,
//! foreground and background dispatch, ordered structural settlement, and
//! the tool-result observation pass.

use super::AgentExecution;
use super::terminal::{CanonicalCommitError, Terminal};
use crate::agent::lifecycle::{ObservedToolInvocation, PreToolView, ToolResultObservation};
use crate::agent::observer::AgentExecutionObserver;
use crate::context::{
    DeferredContextProposal, MAX_DEFERRED_CONTEXT_PROPOSALS, MAX_PROPOSALS_PER_CONTRIBUTOR,
    PostToolBatchOpportunity, validate_user_message_proposal,
};
use crate::durable::TranscriptCursor;
use crate::events::types::{AttemptFailure, RuntimeEvent};
use crate::message::types::{MessageBlock, ToolMessageBlock};
use crate::runtime::identity::{AttemptId, MessageId, ToolCallId, ToolId};
use crate::runtime::interaction::InteractionFailure;
use crate::runtime::types::{CancellationReason, RuntimeError};
#[cfg(test)]
use crate::tools::background::BackgroundDispatchOutcome;
use crate::tools::code_mode::store as code_store;
use crate::tools::environment::ToolEnvironment;
use crate::tools::executor::{
    PreflightOutcome, PreparedInvocation, ProgressReporter, ToolExecutionContext, ToolExecutor,
    ToolRegistry,
};
use crate::tools::invocation::{Authorization, BashHandoff, Review, is_native_bash};
use crate::tools::types::{
    ToolCall, ToolCancellationPhase, ToolExecutionResult, ToolExecutionStatus, ToolInvocation,
    ToolInvocationMode, ToolOrigin, ToolProgress,
};
use futures_util::StreamExt;
use std::sync::Arc;

/// The attempt-local `PostToolBatch` status opportunity together with the
/// durable transcript position frozen when it was established.
///
/// The eligibility marker and its placement fact are one value because one
/// event establishes both — the canonical `ToolResult` batch commit — and
/// they must never be able to drift apart. [`PostToolBatchOpportunity`]
/// stays the pure eligibility marker the status modules see; the cursor
/// beside it is an ordering fact, not a presentation instruction, and no
/// layer below the Runtime Client interprets it.
///
/// Freezing here rather than at observation time is the whole point. A
/// composed status is semantically determined at the primary-step
/// preparation that consumed this opportunity, but it is not *observed*
/// until the durable model-turn-start commit has landed. Inbound acceptance
/// is an independent durable boundary and may legally commit in that window;
/// a placement derived afterwards from "the newest durable position" would
/// follow that unrelated inbound turn instead of the tool batch that caused
/// the composition.
pub(super) struct PendingPostToolBatch {
    /// The eligibility marker consumed by the next primary-step preparation.
    pub(super) opportunity: PostToolBatchOpportunity,
    /// The durable position of the canonical `ToolResult` batch that
    /// established the marker; `None` when that batch committed no visible
    /// transcript item.
    pub(super) transcript_anchor: Option<TranscriptCursor>,
}

struct CallOutcome {
    result: ToolExecutionResult,
    facts: Vec<RuntimeEvent>,
    control_failure: Option<String>,
}

/// One result slot of a committed tool-call batch, preallocated in model
/// call order so completion timing can never influence message identities or
/// canonical ordering.
pub(super) struct CallSlot {
    call: ToolCall,
    /// The canonical registry-resolved tool identity of the call. Both
    /// preflight outcomes carry it, so a rejected slot is identified by the
    /// registry's resolution rather than by the raw model-issued value.
    tool_id: ToolId,
    /// The canonical registry-resolved typed origin of the tool; `None` for
    /// an undeclared call, which names no capability.
    origin: Option<ToolOrigin>,
    prepared: Option<PreparedInvocation>,
    result: Option<ToolExecutionResult>,
    /// The authoritative per-call executor-start frontier. Once true, this
    /// call can never receive a `BeforeStart` cancellation result.
    executor_started: bool,
    /// The retained execution facts of the call (bounded progress
    /// observations, then the deadline intent and cancellation/settlement
    /// control-plane facts when a non-physical winner drove a settlement
    /// phase), committed ahead of the call's terminal completion event.
    completion_facts: Vec<RuntimeEvent>,
    completion_committed: bool,
}

impl CallSlot {
    pub(super) fn resume(
        &mut self,
        completed: &std::collections::BTreeMap<ToolCallId, ToolExecutionResult>,
    ) {
        self.executor_started = true;
        if let Some(result) = completed.get(&self.call.id) {
            self.prepared = None;
            self.result = Some(result.clone());
            self.completion_committed = true;
        }
    }
}

/// Observation-only metadata for one call in an already settled batch.
/// The result body is borrowed from the committed Ledger during observation.
pub(super) struct SettledCall {
    message_id: MessageId,
    origin: Option<ToolOrigin>,
    invocation: Option<ObservedToolInvocation>,
}

/// One deterministic scheduling phase of a tool-call batch.
enum Group {
    /// The slot is already settled (validation rejection); no barrier.
    Trivial,
    /// Adjacent prepared invocations authorize and may execute concurrently.
    /// Todo participates here; the Todo owner serializes provisional list work.
    Concurrent,
}

/// Issue #544: tool-level Sequential/Parallel authoring is removed. Prepared
/// slots authorize and may start concurrently. Todo list mutations stay ordered
/// by the Todo owner/batch writer; they must not split the whole tool batch
/// into global serial stages that block unrelated Read/MCP work.
fn group_at(slots: &[CallSlot], index: usize) -> Group {
    if slots[index].prepared.is_none() {
        Group::Trivial
    } else {
        Group::Concurrent
    }
}

/// End of the concurrent group beginning at `index`.
///
/// Already-settled preflight rejections may sit between prepared siblings and
/// must not split the group. Todo slots participate in the same concurrent
/// group; their owner serializes provisional list mutations.
fn concurrent_group_end(slots: &[CallSlot], index: usize) -> usize {
    debug_assert!(index < slots.len());
    debug_assert!(slots[index].prepared.is_some());
    let mut end = index + 1;
    while end < slots.len() {
        // Extend through prepared siblings (including todo) and settled
        // preflight rejections alike.
        end += 1;
    }
    end
}

/// A failed tool result.
fn failed_result(error: &str) -> ToolExecutionResult {
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: ToolExecutionStatus::Failed {
            error: error.to_owned(),
        },
        content: Vec::new(),
        duration_ms: 0,
        exit_code: None,
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

/// A cancelled tool result carrying the attempt cancellation reason.
fn cancelled_result(reason: CancellationReason) -> ToolExecutionResult {
    cancelled_result_with_phase(reason, ToolCancellationPhase::BeforeStart)
}

/// A cancelled result for a call that already crossed the executor-start frontier.
fn cancelled_after_start(reason: CancellationReason) -> ToolExecutionResult {
    cancelled_result_with_phase(reason, ToolCancellationPhase::DuringExecution)
}

fn cancelled_result_with_phase(
    reason: CancellationReason,
    phase: ToolCancellationPhase,
) -> ToolExecutionResult {
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: ToolExecutionStatus::Cancelled { reason, phase },
        content: Vec::new(),
        duration_ms: 0,
        exit_code: None,
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

/// The bounded foreground progress buffer of one active tool call.
///
/// One foreground invocation owns exactly one buffer. The executor's
/// progress reports are normalized through the one shared UTF-8-safe bound
/// ([`bound_tool_progress`], the same normalization the background registry
/// uses) and retained under the explicit tool-plane cardinality bound
/// [`MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL`]. Once the bound is reached,
/// the first `MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL - 1` observations are
/// pinned and the final slot tracks the newest observation, so retained
/// progress always ends with the most recent executor state and the buffer
/// never exceeds the bound while the executor is still running.
///
/// The buffer is transient current-execution state: only the retained
/// observations become canonical `ToolExecutionProgress` Event Journal facts
/// at batch commit, before their completion event. Coalesced observations
/// never cross the durable execution-fact commit point.
struct ForegroundProgressBuffer {
    call_id: ToolCallId,
    tool_id: ToolId,
    events: std::sync::Mutex<Vec<RuntimeEvent>>,
}

impl ForegroundProgressBuffer {
    /// An empty bounded buffer for one foreground invocation.
    fn new(call_id: ToolCallId, tool_id: ToolId) -> Self {
        Self {
            call_id,
            tool_id,
            events: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Drains the retained progress events in observation order, newest
    /// last. Called exactly once, when the invocation structurally settles.
    pub(super) fn take(&self) -> Vec<RuntimeEvent> {
        std::mem::take(&mut *self.events.lock().expect("progress buffer lock"))
    }

    /// The number of retained observations; test-only invariant probe.
    #[cfg(test)]
    fn retained_len(&self) -> usize {
        self.events.lock().expect("progress buffer lock").len()
    }
}

impl ProgressReporter for ForegroundProgressBuffer {
    fn report(&self, progress: ToolProgress) {
        let bounded = crate::tools::limits::bound_tool_progress(progress);
        let event = RuntimeEvent::ToolExecutionProgress {
            tool_call_id: self.call_id.clone(),
            tool_id: self.tool_id.clone(),
            execution_id: None,
            progress: bounded,
        };
        let mut events = self.events.lock().expect("progress buffer lock");
        if events.len() < crate::tools::limits::MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL {
            events.push(event);
        } else {
            // At capacity the earliest observations are pinned and the final
            // slot tracks the newest observation: first
            // `MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL - 1` progress events,
            // then the latest progress event.
            *events
                .last_mut()
                .expect("the foreground progress bound is positive") = event;
        }
    }
}

/// The progress fanout of one foreground invocation (Issue #178).
///
/// One executor report feeds two consumers of the same bounded value:
///
/// - the durable [`ForegroundProgressBuffer`], unchanged: the retained
///   observations commit as canonical `ToolExecutionProgress` Event
///   Journal facts at batch settlement; and
/// - the attempt's live observation seam, when installed, as one
///   disposable, latest-value, read-only observation emitted while the
///   tool still executes. This half never enters the Event Journal, never
///   blocks the loop, and is never execution evidence.
///
/// The Tool Plane learns nothing about observers or subagents: the fanout
/// is a plain [`ProgressReporter`], so no executor or
/// `ToolExecutionContext` signature changes.
struct ForegroundProgressFanout<'a> {
    /// The durable buffer of the invocation.
    buffer: &'a ForegroundProgressBuffer,
    /// The attempt's live observation seam, when installed.
    observer: Option<&'a dyn AgentExecutionObserver>,
    /// The owning attempt.
    attempt_id: &'a AttemptId,
}

impl ProgressReporter for ForegroundProgressFanout<'_> {
    fn report(&self, progress: ToolProgress) {
        // Normalized once: the buffer's own normalization is idempotent, so
        // both consumers observe the same bounded value and the durable
        // path is byte-identical to the un-fanned-out one.
        let bounded = crate::tools::limits::bound_tool_progress(progress);
        // The shared native driver already stamped genuine liveness before
        // this caller-specific observation can delay it.
        self.buffer.report(bounded.clone());
        if let Some(observer) = self.observer {
            observer.observe_tool_progress(
                self.attempt_id,
                &self.buffer.call_id,
                &self.buffer.tool_id,
                &bounded,
            );
        }
    }
}

struct CallResources<'a> {
    todos: Option<crate::tools::todo::TodoWriter>,
    store: Option<code_store::Invocation<'a>>,
    post: Option<&'a crate::durable::hooks::HookOccurrence>,
}

#[derive(Default)]
pub(super) struct FrozenToolHooks {
    receipts: Vec<(
        crate::durable::hooks::HookFence,
        rustx_types::hooks::HookDisposition,
    )>,
    pub(super) pre: Option<crate::durable::hooks::HookOccurrence>,
    pub(super) post: Option<crate::durable::hooks::HookOccurrence>,
}

impl AgentExecution<'_> {
    fn guidance_route(&self, name: &str) -> crate::capabilities::selection::SourceExposure {
        use crate::capabilities::selection::SourceExposure::{CodeMode, Direct, Disabled};
        let snapshot = self.capability.snapshot();
        let route = snapshot.native_route(name);
        if route != Direct {
            return route;
        }
        let declared = |tools: &[crate::tools::types::ModelToolDefinition]| {
            tools.iter().any(|tool| tool.name == name)
        };
        if self.logical_step.current_input.as_ref().map_or_else(
            || {
                self.store
                    .direct_declarations()
                    .ok()
                    .flatten()
                    .is_some_and(|boundary| declared(&boundary.tools))
            },
            |input| declared(&input.request.input().tools),
        ) {
            Direct
        } else if snapshot.script_registry().definition_refs().any(|tool| {
            tool.name == name && tool.origin == crate::tools::types::ToolOrigin::Builtin
        }) {
            CodeMode
        } else {
            Disabled
        }
    }

    pub(super) async fn run_post_hooks(
        &self,
        post: Option<&crate::durable::hooks::HookOccurrence>,
    ) -> Result<(), crate::durable::ConversationStoreError> {
        if let (Some(runtime), Some(plan)) = (&self.tool_runtime.hooks, post) {
            runtime
                .chain(
                    &*self.store,
                    plan,
                    None,
                    std::time::Instant::now(),
                    self.cancellation.signal(),
                )
                .await?;
        }
        Ok(())
    }

    pub(super) fn recover_tool_hooks(
        &self,
        assistant: &MessageId,
        post: Option<Box<crate::durable::hooks::HookOccurrence>>,
    ) -> Result<FrozenToolHooks, crate::durable::ConversationStoreError> {
        use crate::durable::hooks::HookRunState;
        use rustx_types::hooks::{HookDecision, HookDisposition, HookOutcome};
        let pre = self
            .store
            .read_hook_occurrence(&format!("{assistant}:pre"))?;
        let mut receipts = Vec::new();
        if let Some(plan) = &pre {
            for row in self.store.read_hook_runs(&plan.key)? {
                // Only admitted calls can rejoin this batch. Their pre-tool
                // decisions already own fences. Never claim the handlers again.
                if let (
                    HookRunState::ResultRecorded,
                    Some(fence),
                    Some(HookOutcome::Returned {
                        reply: HookDecision::Allow,
                    }),
                ) = (row.state, row.fence, row.outcome)
                {
                    receipts.push((fence, HookDisposition::Applied));
                } else if row.state != HookRunState::Settled {
                    return Err(crate::durable::ConversationStoreError::TransactionInvalid(
                        "Missing confirmed pre-tool admission receipt".into(),
                    ));
                }
            }
        }
        Ok(FrozenToolHooks {
            pre,
            post: post.map(|p| *p),
            receipts,
        })
    }

    pub(super) async fn freeze_tool_hooks(
        &self,
        message: &MessageId,
        preflight: &[PreflightOutcome],
    ) -> FrozenToolHooks {
        use crate::runtime::hooks::lifecycle::{PhaseIdentity, PhaseInput};
        use rustx_types::hooks::HookPhase;
        let empty = FrozenToolHooks::default();
        let Some(runtime) = self.tool_runtime.hooks.as_ref() else {
            return empty;
        };
        let policy = runtime.policy();
        if preflight.is_empty() || policy.hooks.is_empty() || self.workflow_output.is_some() {
            return empty;
        }
        let inputs = preflight
            .iter()
            .filter_map(|slot| {
                let PreflightOutcome::Ready(prepared) = slot else {
                    return None;
                };
                Some(PhaseInput {
                    builtin_name: matches!(prepared.origin, ToolOrigin::Builtin)
                        .then(|| prepared.invocation.tool_name.clone()),
                    call_id: prepared.invocation.id.canonical_call_id().cloned(),
                    tool_id: Some(prepared.invocation.tool_id.clone()),
                    event: serde_json::json!({"arguments":prepared.invocation.arguments}),
                })
            })
            .collect::<Vec<_>>();
        let identity = |phase, kind: &str| PhaseIdentity {
            ledger_anchor: Some(message),
            phase,
            conversation: &self.request.conversation_id,
            attempt: Some(&self.request.attempt_id),
            turn: Some(crate::runtime::identity::TurnId::new(self.turn.to_string())),
            key: format!("{message}:{kind}"),
        };
        let (pre, post) = tokio::join!(
            runtime.freeze(&policy, identity(HookPhase::PreToolUse, "pre"), &inputs),
            runtime.freeze(&policy, identity(HookPhase::PostToolUse, "post"), &inputs),
        );
        FrozenToolHooks {
            pre,
            post,
            ..Default::default()
        }
    }

    /// Preflights every model-issued tool call of the turn.
    ///
    /// An impossible canonical identity mismatch is a runtime/model-stream
    /// contract failure. Every other defect is a normal result slot: a
    /// business schema violation or unusable argument text is
    /// [`PreflightOutcome::Rejected`] and an undeclared name is
    /// [`PreflightOutcome::Undeclared`].
    ///
    /// A turn the provider cut off at its output limit executes nothing: any
    /// of its calls may carry a truncated prefix that still parses, so every
    /// call settles as a failed result asking the model to re-issue it.
    pub(super) fn preflight_tool_calls(
        &self,
        calls: &[ToolCall],
        finish_reason: &crate::model::finish::ModelFinishReason,
    ) -> Result<Vec<PreflightOutcome>, RuntimeError> {
        let truncated = *finish_reason == crate::model::finish::ModelFinishReason::Length;
        let mut outcomes = Vec::with_capacity(calls.len());
        if calls.is_empty() {
            return Ok(outcomes);
        }
        // A resumed batch has no process-local request. Require the original
        // declaration and the exact current binding before dispatching it.
        let resumed;
        let declared = if let Some(input) = &self.logical_step.current_input {
            &input.request.input().tools
        } else {
            resumed = self
                .store
                .direct_declarations()
                .map_err(|error| RuntimeError::DurableStore {
                    message: error.to_string(),
                })?
                .unwrap_or_default();
            &resumed.tools
        };
        for call in calls {
            if !declared.iter().any(|tool| {
                (tool.name == call.name || tool.id == call.tool_id)
                    && self.tool_registry().model_definition_refs().contains(tool)
            }) {
                outcomes.push(ToolRegistry::undeclared(call));
                continue;
            }
            let mut outcome = self.tool_registry().preflight(call).map_err(|error| {
                let crate::tools::executor::ToolPreflightError::IdentityMismatch { id, name } =
                    error;
                RuntimeError::ContractViolation {
                    message: format!(
                        "tool call identity mismatch: id {id} and name {name:?} do not resolve to the same registered tool"
                    ),
                }
            })?;
            if truncated {
                let error = format!(
                    "Tool call {:?} was not executed: the response hit the output token limit, so its arguments may be truncated. Re-issue the tool call with complete arguments.",
                    call.name
                );
                outcome = match outcome {
                    PreflightOutcome::Ready(prepared) => PreflightOutcome::Rejected {
                        tool_id: prepared.invocation.tool_id,
                        origin: prepared.origin,
                        error,
                    },
                    PreflightOutcome::Rejected {
                        tool_id, origin, ..
                    } => PreflightOutcome::Rejected {
                        tool_id,
                        origin,
                        error,
                    },
                    PreflightOutcome::Undeclared { .. } => PreflightOutcome::Undeclared { error },
                };
            }
            if let PreflightOutcome::Ready(prepared) = &mut outcome {
                match crate::tools::native::agents::resolve_agent_target(
                    prepared,
                    self.subagent_context.as_ref(),
                ) {
                    Ok(target) => prepared.agent_target = target,
                    Err(error) => {
                        outcome = PreflightOutcome::Rejected {
                            tool_id: prepared.invocation.tool_id.clone(),
                            origin: prepared.origin.clone(),
                            error,
                        };
                    }
                }
            }
            if let PreflightOutcome::Ready(prepared) = &outcome
                && crate::tools::code_mode::is_wrapper_id(&prepared.invocation.tool_id)
                && let Err(error) = crate::tools::code_mode::inspect(
                    prepared,
                    self.capability.code_directory(),
                    self.permission_reminder.mode,
                    self.tool_runtime.workspace().root(),
                )
            {
                outcome = PreflightOutcome::Rejected {
                    tool_id: prepared.invocation.tool_id.clone(),
                    origin: prepared.origin.clone(),
                    error,
                };
            }
            outcomes.push(outcome);
        }
        Ok(outcomes)
    }

    /// The immutable `ToolRegistry` handle of the pinned capability snapshot.
    pub(super) fn tool_registry(&self) -> &ToolRegistry {
        self.capability.snapshot().tool_registry()
    }

    /// Executes the turn's tool calls concurrently and commits the
    /// structurally complete result batch in original call order.
    ///
    /// Prepared slots may authorize and start independently. A background
    /// call is settled for the originating attempt when its background
    /// dispatch is accepted, not when the detached work terminates. Domain
    /// owners (Todo, Goal, Scheduler) keep their own synchronization.
    ///
    /// The structural invariant: once the valid Assistant tool-call message is
    /// committed, its entire tool-result batch is settled exactly once.
    /// Every call slot receives exactly one attempt-facing result
    /// (success/failure/cancellation/timeout/validation rejection/accepted
    /// background), canonical `ToolMessageBlock`s are committed in original
    /// model call order, and the batch never splits on cancellation. If
    /// attempt cancellation wins during the batch: in-flight cancellable
    /// foreground executions observe the attempt signal and physically
    /// settle, unstarted calls receive cancelled result slots, committed
    /// background executions stay conversation-owned, prepared-but-
    /// uncommitted dispatches roll back, and the complete batch commits in
    /// call order.
    ///
    /// The returned [`SettledCall`] values identify exactly
    /// the committed facts, in canonical call order. They are the only input
    /// of the tool-result observation pass, which runs strictly after this
    /// function returns and therefore cannot influence structural settlement.
    /// Executes one batch and settles the conversation-owned task list with
    /// it.
    ///
    /// A `todo` call mutates only *staged* list state
    /// ([`crate::tools::todo::ConversationTodoList`]), owned by the
    /// [`TodoBatch`] opened here and reachable only through the writer this
    /// batch hands its own invocations. So the in-memory list is settled by
    /// exactly the same event that makes the batch's snapshots durable: the
    /// atomic `ToolResult` batch commit. What it installs is what *this*
    /// batch's own canonical results published, never whatever happened to be
    /// staged, and every other way out — a durable failure while announcing a
    /// call, a rejected canonical append, a panic — drops the token and
    /// discards the batch's provisional list. The authority a later rebuild
    /// reads back from canonical history and the authority this process holds
    /// therefore cannot disagree.
    ///
    /// The list refuses to hand out a second concurrent batch. A batch that
    /// cannot open one runs without a writer: its `todo` calls settle as
    /// ordinary rejected results and the list stays exactly where canonical
    /// history left it. That is the correct failure — the alternative is a
    /// batch mutating a list it cannot publish.
    pub(super) fn tool_slots(
        calls: Vec<ToolCall>,
        preflight: Vec<PreflightOutcome>,
    ) -> Vec<CallSlot> {
        calls
            .into_iter()
            .zip(preflight)
            .map(|(call, outcome)| match outcome {
                PreflightOutcome::Ready(prepared) => CallSlot {
                    call,
                    tool_id: prepared.invocation.tool_id.clone(),
                    origin: Some(prepared.origin.clone()),
                    prepared: Some(prepared),
                    result: None,
                    completion_facts: Vec::new(),
                    executor_started: false,
                    completion_committed: false,
                },
                PreflightOutcome::Rejected {
                    tool_id,
                    origin,
                    error,
                } => CallSlot {
                    call,
                    tool_id,
                    origin: Some(origin),
                    prepared: None,
                    result: Some(failed_result(&error)),
                    completion_facts: Vec::new(),
                    executor_started: false,
                    completion_committed: false,
                },
                PreflightOutcome::Undeclared { error } => CallSlot {
                    tool_id: call.tool_id.clone(),
                    call,
                    origin: None,
                    prepared: None,
                    result: Some(failed_result(&error)),
                    completion_facts: Vec::new(),
                    executor_started: false,
                    completion_committed: false,
                },
            })
            .collect()
    }

    pub(super) fn admit_auto_tools(
        &self,
        slots: &mut [CallSlot],
        hooks: &FrozenToolHooks,
    ) -> Vec<ToolCallId> {
        let mut started = Vec::new();
        for (index, slot) in slots.iter_mut().enumerate() {
            let Some(prepared) = &slot.prepared else {
                continue;
            };
            if self.workflow_output.is_some()
                || self.cancellation.is_cancelled()
                || (matches!(prepared.origin, ToolOrigin::Builtin)
                    && matches!(prepared.invocation.tool_name.as_str(), "write" | "edit"))
                || hooks.pre.as_ref().is_some_and(|plan| {
                    plan.rules
                        .iter()
                        .any(|rule| rule.tool_call_id.as_ref() == Some(&slot.call.id))
                })
            {
                continue;
            }
            let facts = ParallelAuthFacts::from_execution(index, self, slot);
            if self
                .lifecycle
                .pre_tool_policy()
                .allows_immediately(&facts.view())
            {
                slot.executor_started = true;
                started.push(slot.call.id.clone());
            }
        }
        started
    }

    pub(super) async fn execute_tools(
        &mut self,
        slots: Vec<CallSlot>,
        occurrences: Vec<crate::message::types::ToolCallOccurrenceRef>,
        hooks: FrozenToolHooks,
    ) -> Result<Vec<SettledCall>, CanonicalCommitError> {
        if self.workflow_output.is_some() {
            for slot in &slots {
                let call = &slot.call;
                self.emit(RuntimeEvent::ToolCallRequested {
                    tool_call_id: call.id.clone(),
                    tool_id: call.tool_id.clone(),
                });
                if let Some(error) = self.durable_failure_commit_error() {
                    return Err(error);
                }
            }
        }
        if let Some(changes) = &self.workspace_changes {
            tokio::select! {
                biased;
                () = self.cancellation.cancelled() => {}
                () = changes.before_tools() => {}
            }
        }
        // `None` is either "this composition has no Todo extension" or "the
        // list already has an open batch". Both mean the same thing to this
        // batch: it runs without a Todo writer, so a `todo` call (which a
        // Todo-free composition cannot even make — the Tool is not
        // registered) settles as an ordinary rejected result and no list is
        // touched.
        let batch = self
            .tool_runtime
            .todos()
            .filter(|_| {
                self.capability
                    .snapshot()
                    .resolved_profile()
                    .is_some_and(|profile| profile.extensions.todo().is_some())
            })
            .and_then(crate::tools::todo::ConversationTodoList::open_batch);
        self.execute_tools_staged(slots, occurrences, batch, hooks)
            .await
    }

    fn tool_completion(
        &self,
        slot: &CallSlot,
        facts: Vec<RuntimeEvent>,
        result: Arc<ToolExecutionResult>,
    ) -> crate::durable::ToolCompletion {
        crate::durable::ToolCompletion {
            facts: facts
                .into_iter()
                .map(|fact| self.event_envelope(fact))
                .collect(),
            completed: self.event_envelope(RuntimeEvent::ToolExecutionCompleted {
                tool_call_id: slot.call.id.clone(),
                tool_id: slot.tool_id.clone(),
                result,
            }),
        }
    }

    fn commit_sibling_completion(
        &self,
        completion: crate::durable::ToolCompletion,
    ) -> Result<(), CanonicalCommitError> {
        for event in self
            .store
            .commit_tool_completion(completion)
            .map_err(CanonicalCommitError::Durable)?
        {
            self.record_persisted_event(event);
        }
        Ok(())
    }

    /// Successful scripts are provisional until all earlier sibling writes are
    /// merged. Their only terminal publication is the canonical transaction.
    fn receive_tool_completion(
        &self,
        slots: &mut [CallSlot],
        index: usize,
        outcome: CallOutcome,
    ) -> Result<(), CanonicalCommitError> {
        let CallOutcome {
            result,
            facts,
            control_failure,
        } = outcome;
        let provisional = crate::tools::code_mode::is_wrapper_id(&slots[index].tool_id)
            && matches!(result.status, ToolExecutionStatus::Success);
        slots[index].result = Some(result);
        if let Some(reason) = control_failure {
            slots[index].completion_facts = facts;
            return Err(CanonicalCommitError::Durable(
                crate::durable::ConversationStoreError::Storage(reason),
            ));
        }
        if !provisional && slots.iter().any(|slot| slot.result.is_none()) {
            let slot = &mut slots[index];
            let result = Arc::new(slot.result.as_ref().expect("settled").clone());
            self.commit_sibling_completion(self.tool_completion(slot, facts, result))?;
            slot.completion_committed = true;
        } else {
            slots[index].completion_facts = facts;
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    async fn execute_tools_staged(
        &mut self,
        mut slots: Vec<CallSlot>,
        occurrences: Vec<crate::message::types::ToolCallOccurrenceRef>,
        todos: Option<crate::tools::todo::TodoBatch>,
        mut hooks: FrozenToolHooks,
    ) -> Result<Vec<SettledCall>, CanonicalCommitError> {
        let phase_started = std::time::Instant::now();
        let gates = std::sync::Mutex::new(std::mem::take(&mut hooks.receipts));
        assert_eq!(slots.len(), occurrences.len());
        // One committed snapshot for the whole Assistant batch. Authorized
        // siblings never read another executor's uncommitted overlay.
        let scripts = if slots.iter().any(|slot| {
            slot.prepared.is_some() && crate::tools::code_mode::is_wrapper_id(&slot.tool_id)
        }) {
            let snapshot = self
                .store
                .code_mode_store()
                .map_err(CanonicalCommitError::Durable)?;
            Some((
                snapshot.position,
                code_store::Batch::new(snapshot.values, slots.len()),
            ))
        } else {
            None
        };
        // Freeze each native Bash slot before any sibling authorization starts.
        // Issue #544: authorize each prepared invocation independently.
        // Allowed work may start without waiting for unrelated Ask/Review
        // siblings. Denied/cancelled slots settle their own result only.
        // Invocation identity and validated arguments stay frozen; only the
        // native mutation owner may bind a prepared Write/Edit target onto
        // the slot before authorization.
        //
        // If a group failure arrives after siblings already started, finish a
        // structurally complete result batch before surfacing the failure so
        // Allow side effects cannot outlive missing tool-result messages.
        let mut deferred_group_error: Option<CanonicalCommitError> = None;
        let mut index = 0;
        while index < slots.len() {
            if self.cancellation.is_cancelled() {
                break;
            }
            match group_at(&slots, index) {
                Group::Trivial => {
                    index += 1;
                }
                Group::Concurrent => {
                    // Authorize siblings independently and start each allowed
                    // call as soon as its decision is Allow, without waiting
                    // for unrelated Ask/Review siblings.
                    let end = concurrent_group_end(&slots, index);
                    let mut auth_futures = futures_util::stream::FuturesUnordered::new();
                    // Per-slot auth cancellation: abort only unfinished Ask /
                    // Review waiters without cancel_pending_async tearing down
                    // interactions already owned by started sibling tools.
                    let mut auth_cancels = std::collections::BTreeMap::new();
                    for (slot_index, slot) in slots.iter_mut().enumerate().take(end).skip(index) {
                        if slot.result.is_some() {
                            continue;
                        }
                        if self.cancellation.is_cancelled() {
                            slot.result = Some(if slot.executor_started {
                                cancelled_after_start(self.cancellation.reason())
                            } else {
                                cancelled_result(self.cancellation.reason())
                            });
                            continue;
                        }
                        let mut facts = ParallelAuthFacts::from_execution(slot_index, self, slot);
                        // The prepared invocation moves into the slot's
                        // own future: its remote mutation prepare runs
                        // concurrently with every sibling's bind and
                        // authorization rather than serially gating the
                        // whole group on one wire round-trip each.
                        let mut prepared_opt = slot.prepared.take();
                        let already_started = slot.executor_started;
                        let lifecycle = self.lifecycle.clone();
                        let (auth_trigger, cancellation) =
                            self.cancellation.execution_cancellation().child_execution();
                        auth_cancels.insert(slot_index, auth_trigger);
                        let workspace = self.tool_runtime.workspace();
                        let tool_output = self.tool_runtime.tool_output();
                        let artifacts = self.tool_runtime.artifacts();
                        let pre = hooks.pre.as_ref();
                        let runtime = self.tool_runtime.hooks.as_deref();
                        let store = self.store.as_ref();
                        let gates = &gates;
                        auth_futures.push(Box::pin(async move {
                            if already_started {
                                return (facts.slot_index, prepared_opt, Ok(Authorization::Granted(Review::ModeCleared)));
                            }
                            if let Some(prepared) = prepared_opt.as_mut() {
                                match crate::tools::native::support::bind_invocation_mutation_target(
                                    &prepared.origin,
                                    &prepared.invocation.tool_name,
                                    &prepared.invocation.arguments,
                                    workspace,
                                    tool_output,
                                    artifacts,
                                    &cancellation,
                                )
                                .await
                                {
                                    Ok(mut bound) => {
                                        if let Some(review) = bound.as_mut().and_then(|target| target.review.take()) {
                                            facts.arguments = review;
                                        }
                                        facts.mutation_target = bound.as_ref().map(|target| {
                                            target.path().to_path_buf()
                                        });
                                        prepared.mutation_target = bound;
                                    }
                                    // A bind failure short-circuits
                                    // before permission classification —
                                    // the slot settles failed and is
                                    // never authorized.
                                    Err(error) => {
                                        return (
                                            facts.slot_index,
                                            prepared_opt,
                                            Ok(Authorization::Stopped(failed_result(&error))),
                                        );
                                    }
                                }
                            }
                            let outcome =
                                authorize_owned(&lifecycle, &cancellation, &facts, runtime.zip(pre),store,phase_started,gates).await;
                            (facts.slot_index, prepared_opt, outcome)
                        }));
                    }
                    let mut futures = futures_util::stream::FuturesUnordered::new();
                    let mut remaining_auth = auth_futures.len();
                    // Prefer draining already-started executors before surfacing
                    // a sibling auth/durable failure: dropping run futures would
                    // abandon live work without a structurally complete batch.
                    let mut group_error: Option<CanonicalCommitError> = None;
                    while remaining_auth > 0 && group_error.is_none() {
                        tokio::select! {
                            biased;
                            () = self.cancellation.cancelled() => break,
                            Some((slot_index, prepared_back, outcome)) = auth_futures.next() => {
                                remaining_auth -= 1;
                                auth_cancels.remove(&slot_index);
                                if slots[slot_index].prepared.is_none() {
                                    slots[slot_index].prepared = prepared_back;
                                }
                                match outcome {
                                    Ok(Authorization::Stopped(result)) => {
                                        slots[slot_index].result = Some(result);
                                    }
                                    Ok(Authorization::Granted(review)) => {
                                        if self.cancellation.is_cancelled() {
                                            let reason = self.cancellation.reason();
                                            slots[slot_index].result = Some(if slots[slot_index].executor_started {
                                                cancelled_after_start(reason)
                                            } else {
                                                cancelled_result(reason)
                                            });
                                            continue;
                                        }
                                        let tool_call_id = slots[slot_index].call.id.clone();
                                        let tool_id = slots[slot_index].tool_id.clone();
                                        // Shared emission: run futures already
                                        // hold `&self`, so `&mut self` emit is
                                        // unavailable while siblings proceed.
                                        // Mark started only after Started is
                                        // durable so Completed cannot outrun it.
                                        if !slots[slot_index].executor_started && let Err(message) =
                                            self.emit_shared(RuntimeEvent::ToolExecutionStarted {
                                                tool_call_id,
                                                tool_id,
                                            })
                                        {
                                            group_error =
                                                Some(CanonicalCommitError::Durable(
                                                    crate::durable::ConversationStoreError::Storage(
                                                        message,
                                                    ),
                                                ));
                                            continue;
                                        }
                                        slots[slot_index].executor_started = true;
                                        #[cfg(test)]
                                        self.park_after_tool_start();
                                        if let Some(error) = self.durable_failure_commit_error() {
                                            group_error = Some(error);
                                            continue;
                                        }
                                        let prepared = slots[slot_index]
                                            .prepared
                                            .as_ref()
                                            .expect("unsettled slots are preflighted");
                                        futures.push(Box::pin(self.run_single_call(
                                            slot_index,
                                            prepared.clone(),
                                            review,
                                            occurrences[slot_index].clone(),
                                            CallResources {
                                                todos: todos.as_ref().map(|batch| batch.writer(occurrences[slot_index].clone())),
                                                store: scripts.as_ref().map(|(_, batch)| batch.invocation(slot_index)),
                                                post: hooks.post.as_ref(),
                                            },
                                        )));
                                    }
                                    Err(error) => {
                                        group_error =
                                            Some(error);
                                    }
                                }
                            }
                            Some((slot_index, outcome)) = futures.next(), if !futures.is_empty() => {
                                if let Err(error) = self.receive_tool_completion(&mut slots, slot_index, outcome) { group_error.get_or_insert(error); }
                            }
                        }
                    }
                    // Abort only unfinished auth waiters, then drain so their
                    // Ask/Review interactions settle without orphaning and
                    // without cancelling interactions owned by started tools.
                    if remaining_auth > 0 {
                        let cause = crate::tools::deadline::ToolCancellationCause::Attempt(
                            self.cancellation.reason(),
                        );
                        for trigger in auth_cancels.values() {
                            trigger.cancel(cause);
                        }
                        while let Some((slot_index, prepared_back, outcome)) =
                            auth_futures.next().await
                        {
                            remaining_auth = remaining_auth.saturating_sub(1);
                            auth_cancels.remove(&slot_index);
                            if slots[slot_index].prepared.is_none() {
                                slots[slot_index].prepared = prepared_back;
                            }
                            if slots[slot_index].result.is_some() {
                                continue;
                            }
                            // Keep only decisive Deny/TimedOut outcomes from
                            // aborted waiters. Cancelled placeholders from the
                            // child_execution abort must stay unset so the
                            // group-error / attempt-cancellation fill owns the
                            // canonical ToolMessage text.
                            if let Ok(Authorization::Stopped(result)) = outcome {
                                let aborted_cancel = matches!(
                                    result.status,
                                    crate::tools::types::ToolExecutionStatus::Cancelled { .. }
                                );
                                if !aborted_cancel {
                                    slots[slot_index].result = Some(result);
                                }
                            }
                        }
                    }
                    drop(auth_futures);
                    if group_error.is_none()
                        && let Some(error) = self.durable_failure_commit_error()
                    {
                        group_error = Some(error);
                    }
                    let mut remaining = futures.len();
                    if remaining > 0 {
                        loop {
                            if self.cancellation.is_cancelled() {
                                break;
                            }
                            tokio::select! {
                                biased;
                                () = self.cancellation.cancelled() => break,
                                Some((slot_index, outcome)) = futures.next() => {
                                    if let Err(error) = self.receive_tool_completion(&mut slots, slot_index, outcome) { group_error.get_or_insert(error); }
                                    remaining -= 1;
                                    if remaining == 0 {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    // After cancellation wins, every in-flight foreground
                    // execution still settles: executors observe the attempt
                    // signal in their context and must settle their external
                    // work, and the lifecycle's settlement-authority wait —
                    // bounded against a contract-violating executor by the
                    // settlement control-plane guard (Issue #204) — commits
                    // `OutcomeUnknown` for an executor whose settlement never
                    // confirms, so this drain is finite. The futures are
                    // awaited to completion, never dropped with external
                    // work abandoned.
                    while let Some((slot_index, outcome)) = futures.next().await {
                        if let Err(error) =
                            self.receive_tool_completion(&mut slots, slot_index, outcome)
                        {
                            group_error.get_or_insert(error);
                        }
                    }
                    if let Some(error) = group_error {
                        // Batch-wide: an earlier Sequential/Concurrent group may
                        // already have started even when this group's frontier is
                        // empty.
                        let batch_started = slots.iter().any(|slot| slot.executor_started);
                        if batch_started {
                            deferred_group_error.get_or_insert(error);
                        } else {
                            return Err(error);
                        }
                    }
                    if self.cancellation.interaction_failed() {
                        let batch_started = slots.iter().any(|slot| slot.executor_started);
                        if batch_started {
                            // Keep the first deferred error (e.g. Durable). A later
                            // ControlLost must not rewrite attempt-terminal cause.
                            deferred_group_error.get_or_insert(CanonicalCommitError::Interaction(
                                InteractionFailure::ControlLost,
                            ));
                        } else {
                            return Err(CanonicalCommitError::Interaction(
                                InteractionFailure::ControlLost,
                            ));
                        }
                    }
                    index = end;
                    // A durable/auth failure after a sibling started closes the
                    // start frontier: later groups must not admit new side
                    // effects before the deferred error is returned.
                    if deferred_group_error.is_some() {
                        break;
                    }
                }
            }
        }
        // Cancellation fill runs before ControlLost Failed placeholders so a
        // cancelled attempt keeps Cancelled phase invariants on unset slots
        // (started → DuringExecution, otherwise BeforeStart).
        if self.cancellation.is_cancelled() {
            let reason = self.cancellation.reason();
            for slot in &mut slots {
                if slot.result.is_none() {
                    slot.result = Some(if slot.executor_started {
                        cancelled_after_start(reason)
                    } else {
                        cancelled_result(reason)
                    });
                }
            }
        }
        if self.cancellation.interaction_failed() {
            let started = slots.iter().any(|slot| slot.executor_started);
            if started {
                for slot in &mut slots {
                    if slot.result.is_none() {
                        slot.result = Some(failed_result(
                            "tool authorization aborted after sibling execution started",
                        ));
                    }
                }
                deferred_group_error.get_or_insert(CanonicalCommitError::Interaction(
                    InteractionFailure::ControlLost,
                ));
            } else {
                return Err(CanonicalCommitError::Interaction(
                    InteractionFailure::ControlLost,
                ));
            }
        }
        if deferred_group_error.is_some() {
            for slot in &mut slots {
                if slot.result.is_none() {
                    slot.result = Some(failed_result(
                        "tool authorization aborted after sibling execution started",
                    ));
                }
            }
        }
        // Denied, cancelled, and pre-commit-failed invocations must not
        // leave a live ticketed preparation: actively await each bound
        // target's abort rather than relying on the owner's drop alone.
        // A committed owner is already consumed and aborts nothing.
        for slot in &mut slots {
            if let Some(bound) = slot
                .prepared
                .as_mut()
                .and_then(|prepared| prepared.mutation_target.take())
            {
                bound.abort().await;
            }
        }
        // Physical completions may arrive out of order. Canonical results
        // always follow the block order of the assistant's tool calls.
        let observe =
            !self.lifecycle.tool_result_observers().is_empty() && !self.cancellation.is_cancelled();
        // Merge before freezing post-tool hooks, completion events or model
        // results. An overflow fails only that script and leaves earlier writes intact.
        let code_mode_store = scripts.and_then(|(position, mut batch)| {
            let mut owner = None;
            for (index, slot) in slots.iter_mut().enumerate() {
                if !crate::tools::code_mode::is_wrapper_id(&slot.tool_id) {
                    continue;
                }
                let cancellation = slot.completion_facts.iter().find_map(|event| match event {
                    RuntimeEvent::ToolExecutionCancellationRequested { cause, .. } => Some(*cause),
                    _ => None,
                });
                let result = slot.result.as_mut().expect("settled script slot");
                // A sibling can keep the batch open after this VM returned.
                // The pending Store delta remains subject to cancellation.
                let cancellation = cancellation.or_else(|| {
                    self.cancellation.is_cancelled().then(|| {
                        crate::tools::deadline::ToolCancellationCause::Attempt(
                            self.cancellation.reason(),
                        )
                    })
                });
                if batch.settle(index, result, cancellation) {
                    owner = Some(occurrences[index].clone());
                }
            }
            owner.map(|owner| crate::durable::CodeModeStoreCommit {
                owner,
                snapshot: crate::durable::CodeModeStore {
                    position,
                    values: batch.into_values(),
                },
            })
        });
        let mut completions = Vec::new();
        let mut blocks = Vec::with_capacity(slots.len());
        let mut settled = Vec::new();
        if let Some(plan) = &mut hooks.post {
            plan.rules.retain_mut(|rule| {
                let Some(slot) = slots.iter().find(|slot| {
                    Some(&slot.call.id) == rule.tool_call_id.as_ref() && slot.executor_started
                }) else {
                    return false;
                };
                let result = slot.result.as_ref().expect("settled executor slot");
                crate::runtime::hooks::observe_result(&mut rule.input, result);
                true
            });
        }
        for (mut slot, occurrence) in slots.into_iter().zip(occurrences) {
            let result = Arc::new(slot.result.take().expect("every call slot settles"));
            if slot.executor_started && !slot.completion_committed {
                let facts = std::mem::take(&mut slot.completion_facts);
                completions.push(self.tool_completion(&slot, facts, Arc::clone(&result)));
            }
            let id = MessageId::new(format!(
                "{}-tool-{}-{}",
                self.request.attempt_id,
                self.turn,
                occurrence.block_index.get()
            ));
            if observe {
                settled.push(SettledCall {
                    message_id: id.clone(),
                    invocation: slot.prepared.map(|prepared| ObservedToolInvocation {
                        tool_id: slot.tool_id.clone(),
                        origin: prepared.origin,
                        mode: prepared.invocation.mode,
                        arguments: prepared.invocation.arguments,
                    }),
                    origin: slot.origin,
                });
            }
            blocks.push(MessageBlock::Tool(ToolMessageBlock {
                id,
                occurrence,
                tool_call_id: slot.call.id,
                tool_id: slot.tool_id,
                result,
            }));
        }
        let gates = gates.into_inner().expect("hook gate receipts");
        let post = hooks.post.as_ref().filter(|p| !p.rules.is_empty());
        let effects = crate::durable::hooks::ToolBatchHooks::Live {
            pre: hooks.pre.clone().map(Box::new),
            gates,
            observations: post.cloned().map(Box::new),
            cancelled: self.cancellation.is_cancelled(),
            now: chrono::Utc::now(),
        };
        let next_turn = (!self.cancellation.is_cancelled()
            && deferred_group_error.is_none()
            && !self.cancellation.interaction_failed())
        .then(|| {
            let mut event = self.event_envelope(RuntimeEvent::TurnStarted);
            event.turn_id = Some(crate::runtime::identity::TurnId::new(
                (self.turn + 1).to_string(),
            ));
            event
        });
        self.next_turn_started = next_turn.is_some();
        let round = crate::durable::ToolRoundHandover {
            completions,
            code_mode_store,
            turn_completed: self.event_envelope(RuntimeEvent::TurnCompleted),
            next_turn,
        };
        let batch_anchor = self.commit_tool_result_batch(blocks, todos, effects, round)?;
        self.run_post_hooks(post)
            .await
            .map_err(CanonicalCommitError::Durable)?;
        // The complete canonical ToolResult batch, not an individual tool
        // completion, establishes one attempt-local PostToolBatch
        // opportunity for the next primary step that already exists.
        //
        // The batch's own durable position is frozen with the marker, here,
        // at the commit that allocated it. That is the linearization point at
        // which "after this tool batch" becomes a determined fact; a status
        // composed from this opportunity keeps it no matter what else the
        // conversation durably accepts before the composition is observed.
        self.pending_post_tool_batch = Some(PendingPostToolBatch {
            opportunity: PostToolBatchOpportunity {},
            transcript_anchor: batch_anchor,
        });
        // FND-06 can kill a real process in the narrow window after the
        // canonical batch commit and before the next primary-step
        // preparation. The marker is deliberately process-local; this hook
        // proves recovery does not synthesize it from durable tool history.
        crate::runtime::process_death::reach("after:post_tool_batch_marker");

        if let Some(error) = deferred_group_error {
            return Err(error);
        }
        Ok(settled)
    }

    /// Runs the immutable tool-result observation pass of one structurally
    /// settled tool batch and stages its bounded deferred context proposals.
    ///
    /// Invocation order is the canonical `ToolCall` batch order (never
    /// physical completion order) and, within one call, the registered
    /// observers' logical identity order. The staged proposals therefore keep
    /// the canonical deferred order
    /// `(ToolCall batch position, producer identity, proposal FIFO)`, with no
    /// registration-order term.
    ///
    /// # The transaction boundary
    ///
    /// Every observer return value is validated **before** anything is staged:
    /// its proposal count against the established
    /// [`MAX_PROPOSALS_PER_CONTRIBUTOR`] bound, the running total against
    /// [`MAX_DEFERRED_CONTEXT_PROPOSALS`], and every proposal body against the
    /// same bounded content contract Context Assembly applies. An oversized
    /// observation can therefore never be appended to the attempt buffer and
    /// discovered one step later.
    ///
    /// The pass is transactional: any failure — a failing observer, a bound
    /// violation, invalid content, or observable cancellation — discards every
    /// proposal of this pass *and* clears the attempt's deferred buffer, so no
    /// partial deferred state survives. The already-committed Assistant
    /// tool-call message and its complete canonical `ToolMessage` batch are
    /// untouched either way; they were committed before this function is
    /// called.
    ///
    /// # Cancellation precedence
    ///
    /// The observer receives no cancellation handle; the loop keeps
    /// cancellation ownership. A bounded observation that is already running
    /// settles rather than being dropped, but observable cancellation is
    /// checked before each observer starts and again once it settles, before
    /// its return value is consumed. Once cancellation is observable, no later
    /// observer starts and neither an observer's success nor its failure can
    /// decide the terminal outcome.
    pub(super) async fn run_tool_result_observations(
        &mut self,
        settled: &[SettledCall],
    ) -> Result<(), Terminal> {
        if settled.is_empty() {
            return Ok(());
        }
        let observers = self.lifecycle.tool_result_observers();
        match self.observe_settled_batch(observers, settled).await {
            Ok(staged) => {
                self.deferred_context.extend(staged);
                Ok(())
            }
            Err(terminal) => {
                // Nothing of this pass was staged, and no earlier pass may
                // survive a failed or cancelled one: the attempt settles
                // terminally, and it settles with an empty deferred buffer.
                self.deferred_context.clear();
                Err(terminal)
            }
        }
    }

    /// The pass body: one observation per (settled call, bound observer),
    /// validated at its transaction boundary and accumulated into a
    /// pass-local buffer that is never visible to the attempt on failure.
    ///
    /// Cancellation is checked at two points around every observation, and
    /// both belong to the Agent Loop alone:
    ///
    /// ```text
    /// cancellation check          ← an observer never starts after this
    /// await observer
    /// cancellation check          ← wins over the observer's Ok *or* Err
    /// consume result, validate, stage
    /// ```
    ///
    /// An in-flight bounded observation is allowed to settle rather than being
    /// dropped, but once cancellation is observable it decides the terminal
    /// outcome: a later observer never starts, and an observer's failure can
    /// no longer become `ToolResultObservationFailed`.
    async fn observe_settled_batch(
        &self,
        observers: &[crate::agent::lifecycle::RegisteredToolResultObserver],
        settled: &[SettledCall],
    ) -> Result<Vec<DeferredContextProposal>, Terminal> {
        let already_staged = self.deferred_context.len();
        let mut staged: Vec<DeferredContextProposal> = Vec::new();
        for (batch_position, call) in settled.iter().enumerate() {
            let Some(MessageBlock::Tool(committed)) =
                self.conversation.ledger().get(&call.message_id)
            else {
                unreachable!("observation batch identifies an installed tool result");
            };
            // An undeclared call names no capability for an observer to
            // recognize; its failed result is already canonical.
            let Some(origin) = &call.origin else {
                continue;
            };
            for registered in observers {
                if self.cancellation.is_cancelled() {
                    return Err(self.cancelled_terminal());
                }
                let observation = ToolResultObservation {
                    attempt_id: &self.request.attempt_id,
                    conversation_id: &self.request.conversation_id,
                    turn: self.turn,
                    batch_position,
                    call_id: &committed.tool_call_id,
                    tool_id: &committed.tool_id,
                    origin,
                    invocation: call.invocation.as_ref(),
                    result: &committed.result,
                };
                let observed = registered
                    .observer()
                    .observe_tool_result(&observation)
                    .await;
                // Cancellation that became observable while this bounded
                // observation was in flight wins here, before the return value
                // is consumed. This is why an observer that fails during an
                // already-cancelled attempt cannot convert cancellation into
                // `ToolResultObservationFailed`.
                if self.cancellation.is_cancelled() {
                    return Err(self.cancelled_terminal());
                }
                let proposals = observed.map_err(|error| Terminal::Failed {
                    failure: AttemptFailure::Runtime {
                        error: RuntimeError::ToolResultObservationFailed {
                            message: error.message,
                        },
                    },
                })?;
                // The transaction boundary. Nothing below has touched the
                // attempt's deferred buffer yet, and nothing will until the
                // whole pass validates.
                if proposals.len() > MAX_PROPOSALS_PER_CONTRIBUTOR {
                    return Err(Self::deferred_rejected(format!(
                        "deferred-context producer {:?} returned {} proposals for call {}, \
                         above the bounded proposal limit {MAX_PROPOSALS_PER_CONTRIBUTOR}",
                        registered.producer(),
                        proposals.len(),
                        committed.tool_call_id
                    )));
                }
                if already_staged + staged.len() + proposals.len() > MAX_DEFERRED_CONTEXT_PROPOSALS
                {
                    return Err(Self::deferred_rejected(format!(
                        "the observation pass of turn {} would stage more than \
                         {MAX_DEFERRED_CONTEXT_PROPOSALS} deferred proposals",
                        self.turn
                    )));
                }
                for proposal in proposals {
                    validate_user_message_proposal(proposal.message()).map_err(|error| {
                        Self::deferred_rejected(format!(
                            "deferred-context producer {:?} proposed invalid context for \
                             call {}: {error}",
                            registered.producer(),
                            committed.tool_call_id
                        ))
                    })?;
                    staged.push(DeferredContextProposal {
                        // The producer comes from the binding, never from the
                        // observer's return value — and it is still only a
                        // reference until Context Assembly resolves it.
                        producer: registered.producer().clone(),
                        proposal,
                    });
                }
            }
        }
        Ok(staged)
    }

    /// Runs one logical tool call of the batch.
    ///
    /// Foreground invocations race against attempt cancellation (biased):
    /// when cancellation is already observable, no new execution progress
    /// begins, and an in-flight execution settles by observing the attempt
    /// signal in its context. Background invocations are dispatched through
    /// the conversation background registry's ownership commit. The slot
    /// index is returned so physical completion order can be recorded while
    /// canonical results remain model-call ordered. The progress capability
    /// is the executor's declaration frozen into the admitted invocation at
    /// preflight (Issue #204); background dispatch has no idle watchdog and
    /// ignores it.
    async fn run_single_call(
        &self,
        call_index: usize,
        prepared: PreparedInvocation,
        review: Review,
        occurrence: crate::message::types::ToolCallOccurrenceRef,
        resources: CallResources<'_>,
    ) -> (usize, CallOutcome) {
        let environment = self.capability.snapshot().effective_environment().clone();
        let mut outcome = match prepared.invocation.mode {
            ToolInvocationMode::Foreground => {
                self.run_foreground(
                    &prepared,
                    review,
                    &occurrence,
                    environment,
                    CallResources {
                        todos: resources.todos.clone(),
                        ..resources
                    },
                )
                .await
            }
            // A detached execution outlives this batch, so it is handed no
            // task-list authority: nothing it does can land in the snapshot
            // this batch is about to commit.
            ToolInvocationMode::Background => CallOutcome {
                result: self
                    .dispatch_background(&prepared.invocation, environment)
                    .await,
                facts: Vec::new(),
                control_failure: None,
            },
        };
        outcome
            .result
            .add_output_guidance(self.guidance_route("read"));
        // The batch writer owns these effects even when the outer script failed.
        if let Some(writer) = resources.todos {
            writer.finish(&mut outcome.result);
        } else {
            outcome.result.todo_effects.clear();
        }
        (call_index, outcome)
    }

    #[cfg(test)]
    fn park_after_tool_start(&self) {
        if let Some(pause) = self
            .pauses
            .tool_start_pause
            .lock()
            .expect("tool start pause lock")
            .as_ref()
        {
            pause.park();
        }
    }

    #[cfg(test)]
    fn park_after_tool_cancellation_settlement(&self) {
        if let Some(pause) = self
            .pauses
            .tool_cancellation_settlement_pause
            .lock()
            .expect("tool cancellation settlement pause lock")
            .as_ref()
        {
            pause.park();
        }
    }

    #[cfg(test)]
    fn park_after_tool_physical_settlement(&self) {
        if let Some(pause) = self
            .pauses
            .tool_physical_settlement_pause
            .lock()
            .expect("tool physical settlement pause lock")
            .as_ref()
        {
            pause.park();
        }
    }

    pub(super) fn script_binding(&self) -> Result<String, String> {
        let snapshot = self.capability.snapshot();
        let binding = serde_json::to_vec(&(
            self.request.model.primary().invocation_config(),
            snapshot.revision(),
            snapshot.workspace_root(),
            snapshot.tool_registry().definitions(),
            snapshot.script_registry().definitions(),
            self.capability.code_directory().review_capabilities(),
            self.tool_runtime
                .hooks
                .as_ref()
                .map_or_default(|runtime| runtime.policy().hooks.clone()),
        ))
        .map_err(|e| e.to_string())?;
        Ok(format!(
            "{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(&binding)
        ))
    }

    fn admit_resumable(
        &self,
        owner: &crate::message::types::ToolCallOccurrenceRef,
        invocation: &crate::tools::types::ToolInvocation,
        review: Review,
        post: Option<&crate::durable::hooks::HookOccurrence>,
    ) -> Result<Option<Review>, String> {
        use crate::durable::script::Admission;
        let mut admission = Admission {
            attempt: self.request.attempt_id.clone(),
            principal: self.request.agent_id.clone(),
            turn: self.turn,
            invocation: invocation.clone(),
            approved: review == Review::HumanApproved,
            binding: self.script_binding()?,
            post: post.cloned().map(Box::new),
        };
        if let Some(body) = self
            .store
            .script_transition(owner, 1)
            .map_err(|e| e.to_string())?
        {
            let original: Admission = serde_json::from_str(&body).map_err(|e| e.to_string())?;
            admission.approved = original.approved;
            if original != admission {
                return Ok(None);
            }
            return Ok(Some(if original.approved {
                Review::HumanApproved
            } else {
                Review::ModeCleared
            }));
        }
        crate::runtime::process_death::reach("before:script_admission");
        self.store
            .commit_script_transition(
                owner,
                0,
                vec![serde_json::to_string(&admission).map_err(|e| e.to_string())?],
                None,
            )
            .map_err(|e| e.to_string())?;
        crate::runtime::process_death::reach("after:script_admission");
        Ok(Some(review))
    }

    /// Caller resources and canonical observation surround the native driver.
    #[allow(clippy::too_many_lines)] // Caller context and canonical fact projection stay together.
    async fn run_foreground(
        &self,
        prepared: &PreparedInvocation,
        review: Review,
        occurrence: &crate::message::types::ToolCallOccurrenceRef,
        environment: ToolEnvironment,
        resources: CallResources<'_>,
    ) -> CallOutcome {
        use crate::tools::invocation::InvocationFact;
        let CallResources { todos, store, post } = resources;
        let invocation = &prepared.invocation;
        let progress_capability = prepared.progress_capability;
        let call_id = invocation
            .id
            .canonical_call_id()
            .expect("Agent-owned invocation");
        let executor = self.tool_registry().executor(&invocation.tool_id);
        let buffer = ForegroundProgressBuffer::new(call_id.clone(), invocation.tool_id.clone());
        let progress = ForegroundProgressFanout {
            buffer: &buffer,
            observer: self.observer,
            attempt_id: &self.request.attempt_id,
        };
        let execution_cancellation = self.cancellation.execution_cancellation();
        let mut context = ToolExecutionContext::new(
            &self.request.conversation_id,
            None,
            execution_cancellation.clone(),
            self.tool_runtime.workspace(),
            &progress,
            self.tool_runtime.artifacts(),
            self.tool_runtime.tool_output(),
            &environment,
        );
        context.bash_route = self.guidance_route("bash");
        context.bound_mutation = prepared.mutation_target.clone();
        context.bound_agent = prepared.agent_target.clone();
        context.registered_origin = Some(&prepared.origin);
        let context = match self.lifecycle.native_questionnaire_requester(
            self.request.attempt_id.clone(),
            execution_cancellation,
            self.turn,
        ) {
            Some(requester) => context.with_questionnaire_requester(requester),
            None => context,
        };
        let mut context = context;
        context.schedule = Some(Box::new(crate::scheduler::control::ScheduleToolContext {
            control: self.tool_runtime.schedule().clone(),
            grant: &self.schedule_authorization,
        }));
        if let Some(changes) = &self.workspace_changes
            && let Some(target) = prepared.mutation_target.as_ref()
        {
            changes.capture(target.path()).await;
        }
        #[cfg(test)]
        {
            context.workspace_changes = self.workspace_changes.clone();
        }
        context.model_invocation = Some(self.request.model.primary());
        context.attempt_id = Some(&self.request.attempt_id);
        if self
            .capability
            .snapshot()
            .resolved_profile()
            .is_some_and(|profile| profile.extensions.goal().is_some())
            && let Some(goal) = self.tool_runtime.goal()
        {
            context.goal = Some(Box::new(crate::goal::GoalToolContext {
                domain: goal.clone(),
                human: &self.goal_human_grant,
                executor: self.goal_executor.as_ref(),
                mailbox: self.tool_runtime.mailbox(),
            }));
        }
        // The task-list authority of *this* batch, named rather than
        // ambient: an invocation that is not part of a batch never receives
        // one, and therefore never writes provisional list state.
        let context = match todos {
            Some(todos) => context.with_todos(todos),
            None => context,
        };
        // The attempt's *own* immutable generation, named rather than
        // ambient. A registered executor never reaches runtime-current
        // resources, so a reload that commits a newer generation mid-attempt
        // cannot be observed by this invocation.
        let context = match &self.subagent_context {
            Some(subagent) => context.with_subagent_context(subagent.clone()),
            None => context,
        };
        let registration = self.tool_registry().foreground_policy(&invocation.tool_id);
        let mut context = context;
        context.canonical_occurrence = Some(occurrence);
        if registration.is_composite() {
            context.native = Some(Arc::new(
                crate::tools::invocation::NativeInvocationServices {
                    task: self.permission_task.clone(),
                    lifecycle: self.lifecycle.clone(),
                    runtime: self.tool_runtime.clone(),
                    clock: self.monotonic_clock.clone(),
                    leaf_policy: self.tool_deadline_policy,
                    execution: crate::runtime::interaction::InteractionExecution::Attempt {
                        attempt_id: self.request.attempt_id.clone(),
                        turn: self.turn,
                    },
                    descendants: crate::tools::invocation::NativeChildScope::default(),
                },
            ));
        }

        let code_control_failure = std::sync::OnceLock::new();
        let emit_native =
            |id: &crate::tools::types::ToolInvocationId,
             tool_id: &crate::runtime::identity::ToolId,
             fact: crate::tools::invocation::NativeInvocationFact| {
                self.emit_shared(RuntimeEvent::NativeToolInvocation {
                    invocation_id: id.clone(),
                    tool_id: tool_id.clone(),
                    fact,
                })
                .map_err(crate::tools::invocation::InvocationControlFailure::Authority)
            };
        let is_code_mode = crate::tools::code_mode::is_wrapper_id(&invocation.tool_id);
        let direct_wait = prepared.origin == ToolOrigin::Builtin
            && (matches!(
                invocation.tool_name.as_str(),
                "ask_user_question" | "wait_agent"
            ) || (invocation.tool_name == "job_output"
                && invocation.arguments["wait"] == true));
        let review = if is_code_mode || direct_wait {
            match self.admit_resumable(occurrence, invocation, review, post) {
                Ok(Some(review)) => review,
                Ok(None) => {
                    return CallOutcome {
                        result: failed_result(
                            "The admitted tool or its execution environment changed. Recovery stopped before dispatch.",
                        ),
                        facts: Vec::new(),
                        control_failure: None,
                    };
                }
                Err(reason) => {
                    return CallOutcome {
                        result: failed_result(&reason),
                        facts: Vec::new(),
                        control_failure: Some(reason),
                    };
                }
            }
        } else {
            review
        };
        if is_code_mode {
            context.code_mode = Some(crate::tools::code_mode::InvocationContext {
                journal: &self.store,
                turn: self.turn,
                directory: self.capability.code_directory(),
                capability: &self.capability,
                review,
                emit: &emit_native,
                control_failure: &code_control_failure,
                store: store.expect("Code Mode batch admission"),
            });
        }
        let retain_code_control_failure = |reason: &str| {
            let _ = code_control_failure.set(reason.to_owned());
        };

        #[cfg(test)]
        let armed = |deadline| {
            if let Some(signal) = self
                .pauses
                .tool_deadline_armed
                .lock()
                .expect("deadline signal")
                .as_ref()
            {
                signal.armed(deadline);
            }
        };
        #[cfg(test)]
        let cancellation_won = || self.park_after_tool_cancellation_settlement();
        #[cfg(test)]
        let completion_won = || self.park_after_tool_physical_settlement();
        let mut invocation_to_execute = invocation.clone();
        let handoff = is_native_bash(prepared).then(|| {
            BashHandoff::prepare(
                &mut invocation_to_execute,
                self.tool_runtime.background(),
                &self.capability,
            )
        });
        let driver = crate::tools::invocation::ForegroundInvocation {
            clock: &*self.monotonic_clock,
            policy: self.tool_deadline_policy,
            registration,
            handoff: handoff.as_ref().map(|executor| &executor.handoff),
            on_control_failure: is_code_mode.then_some(&retain_code_control_failure),
            #[cfg(test)]
            deadline_armed: Some(&armed),
            #[cfg(test)]
            cancellation_won: Some(&cancellation_won),
            #[cfg(test)]
            completion_won: Some(&completion_won),
        };
        let execution: &dyn ToolExecutor = handoff.as_ref().map_or(&*executor, |executor| executor);
        let operation = driver.execute(
            execution,
            invocation_to_execute,
            progress_capability,
            context,
        );
        let outcome = if direct_wait {
            crate::runtime::wait::NativeWait::direct(
                self.store.clone(),
                self.request.attempt_id.clone(),
                invocation.id.clone(),
                occurrence,
            )
            .scope(operation)
            .await
        } else {
            operation.await
        };
        let result = outcome.result;
        let facts = outcome.facts;
        let mut events = buffer.take();
        events.extend(facts.into_iter().map(|fact| match fact {
            InvocationFact::Deadline { kind } => RuntimeEvent::ToolExecutionDeadlineFired {
                tool_call_id: call_id.clone(),
                tool_id: invocation.tool_id.clone(),
                kind,
            },
            InvocationFact::CancellationRequested { cause } => {
                RuntimeEvent::ToolExecutionCancellationRequested {
                    tool_call_id: call_id.clone(),
                    tool_id: invocation.tool_id.clone(),
                    cause,
                }
            }
            InvocationFact::SettlementObserved { certainty } => {
                RuntimeEvent::ToolExecutionSettlementObserved {
                    tool_call_id: call_id.clone(),
                    tool_id: invocation.tool_id.clone(),
                    certainty,
                }
            }
            InvocationFact::SettlementControlFailed { reason } => {
                RuntimeEvent::ToolExecutionSettlementControlFailed {
                    tool_call_id: call_id.clone(),
                    tool_id: invocation.tool_id.clone(),
                    reason,
                }
            }
        }));
        CallOutcome {
            result,
            facts: events,
            control_failure: code_control_failure.into_inner(),
        }
    }

    /// Dispatches one background invocation through the conversation-owned
    /// background registry.
    ///
    /// The dispatch is two-stage: prepare allocates the deterministic
    /// execution id and parks the runner behind its commit gate; commit
    /// performs the final attempt-cancellation checkpoint and produces the
    /// accepted result exactly when conversation ownership commits. A
    /// rolled-back dispatch produces a cancelled result slot for the
    /// originating attempt, never a detached execution.
    async fn dispatch_background(
        &self,
        invocation: &ToolInvocation,
        environment: ToolEnvironment,
    ) -> ToolExecutionResult {
        if invocation.tool_id.as_str() == "tool-bash" {
            return crate::tools::invocation::dispatch_bash(
                invocation,
                environment,
                self.tool_runtime.background(),
                &self.capability,
                &self.cancellation.execution_cancellation(),
            )
            .await;
        }
        #[cfg(not(test))]
        return failed_result("only native Bash can run as a background job");
        #[cfg(test)]
        {
            let Some(mcp_leases) = self.capability.mcp_leases() else {
                return failed_result("the admitted MCP generation is already physically retired");
            };
            let registry = self.tool_runtime.background();
            let executor = self.tool_registry().executor(&invocation.tool_id);
            let prepared = registry.prepare_dispatch_with_mcp_leases(
                invocation,
                &executor,
                environment,
                mcp_leases,
            );
            match prepared {
                Ok(prepared) => {
                    match self
                    .tool_runtime
                    .background()
                    .commit_dispatch_owned(prepared, &self.cancellation.signal())
                    .await
                {
                    Ok(
                        BackgroundDispatchOutcome::Accepted { result, .. }
                        | BackgroundDispatchOutcome::ForegroundFinished(result),
                    ) => result,
                    // A rolled-back dispatch (attempt cancellation won at
                    // the ownership boundary) or a refused commit (the
                    // owning conversation runtime is not activated) both
                    // leave no detached execution; the originating attempt
                    // observes a cancelled result slot.
                    Ok(BackgroundDispatchOutcome::RolledBack)
                    | Err(
                        crate::tools::background::BackgroundDispatchError::ConversationInactive {
                            ..
                        },
                    ) => cancelled_result(self.cancellation.reason()),
                    Err(error) => failed_result(&error.to_string()),
                }
                }
                Err(_) if self.cancellation.is_cancelled() => {
                    cancelled_result(self.cancellation.reason())
                }
                Err(error) => failed_result(&error.to_string()),
            }
        }
    }
}

/// Owned pre-tool facts for one parallel authorization future.
struct ParallelAuthFacts {
    task: Option<Arc<crate::runtime::permission::PermissionTaskEvidence>>,
    slot_index: usize,
    conversation_id: crate::runtime::identity::ConversationId,
    attempt_id: AttemptId,
    turn: u32,
    invocation_id: crate::tools::types::ToolInvocationId,
    tool_id: ToolId,
    tool_name: String,
    origin: ToolOrigin,
    mode: ToolInvocationMode,
    arguments: serde_json::Value,
    audit_arguments: serde_json::Value,
    script_capabilities: Option<serde_json::Value>,
    elevation_reason: Option<String>,
    workspace_root: std::path::PathBuf,
    /// Bound Write/Edit target held from authorize through execute/commit.
    mutation_target: Option<std::path::PathBuf>,
    resource_permission: crate::runtime::permission::ResourcePermissionValue,
}

impl ParallelAuthFacts {
    fn view(&self) -> PreToolView<'_> {
        PreToolView {
            task: self.task.as_deref(),
            conversation_id: &self.conversation_id,
            execution: crate::runtime::interaction::InteractionExecution::Attempt {
                attempt_id: self.attempt_id.clone(),
                turn: self.turn,
            },
            invocation_id: &self.invocation_id,
            tool_id: &self.tool_id,
            tool_name: &self.tool_name,
            origin: &self.origin,
            mode: self.mode,
            arguments: &self.arguments,
            audit_arguments: &self.audit_arguments,
            script_capabilities: self.script_capabilities.as_ref(),
            elevation_reason: self.elevation_reason.as_deref(),
            workspace_root: Some(self.workspace_root.as_path()),
            mutation_target: self.mutation_target.as_deref(),
            resource_permission: self.resource_permission,
        }
    }

    fn from_execution(slot_index: usize, execution: &AgentExecution<'_>, slot: &CallSlot) -> Self {
        let prepared = slot
            .prepared
            .as_ref()
            .expect("a policy decision requires a preflight-ready invocation");
        let resource_permission = crate::tools::invocation::resource_permission(
            prepared,
            execution.subagent_context.as_ref(),
            execution.permission_reminder.mode,
        );
        Self {
            task: execution.permission_task.clone(),
            slot_index,
            conversation_id: execution.request.conversation_id.clone(),
            attempt_id: execution.request.attempt_id.clone(),
            turn: execution.turn,
            invocation_id: prepared.invocation.id.clone(),
            tool_id: prepared.invocation.tool_id.clone(),
            tool_name: prepared.invocation.tool_name.clone(),
            origin: prepared.origin.clone(),
            mode: prepared.invocation.mode,
            arguments: prepared.invocation.arguments.clone(),
            audit_arguments: slot.call.arguments.clone(),
            script_capabilities: crate::tools::code_mode::is_wrapper_id(
                &prepared.invocation.tool_id,
            )
            .then(|| execution.capability.code_directory().review_capabilities()),
            elevation_reason: prepared.elevation_reason.clone(),
            workspace_root: execution.tool_runtime.workspace().root().to_path_buf(),
            mutation_target: prepared
                .mutation_target
                .as_ref()
                .map(|target| target.path().to_path_buf()),
            resource_permission,
        }
    }
}

async fn authorize_owned(
    lifecycle: &crate::agent::AttemptLifecycle,
    cancellation: &crate::runtime::cancellation::ExecutionCancellation,
    facts: &ParallelAuthFacts,
    hook: Option<(
        &crate::runtime::hooks::lifecycle::LifecycleHooks,
        &crate::durable::hooks::HookOccurrence,
    )>,
    store: &dyn crate::durable::ConversationStore,
    started: std::time::Instant,
    gates: &std::sync::Mutex<
        Vec<(
            crate::durable::hooks::HookFence,
            rustx_types::hooks::HookDisposition,
        )>,
    >,
) -> Result<Authorization, CanonicalCommitError> {
    let view = facts.view();
    if let Some((hooks, plan)) = hook {
        let call = facts
            .invocation_id
            .canonical_call_id()
            .expect("canonical agent invocation");
        let deny = if let Some(reason) = lifecycle.pre_tool_policy().deterministic_denial(&view) {
            for (ordinal, _) in plan
                .rules
                .iter()
                .enumerate()
                .filter(|(_, rule)| rule.tool_call_id.as_ref() == Some(call))
            {
                store
                    .retire_hook_run(
                        &plan.key,
                        ordinal,
                        rustx_types::hooks::HookDisposition::SkippedByNativePolicy,
                    )
                    .map_err(CanonicalCommitError::Durable)?;
            }
            Some(reason)
        } else {
            let decision = hooks
                .chain(
                    store,
                    plan,
                    Some(call),
                    started,
                    cancellation.signal().clone(),
                )
                .await
                .map_err(CanonicalCommitError::Durable)?;
            gates
                .lock()
                .expect("hook gate receipts")
                .extend(decision.gates);
            decision.deny
        };
        // The gate has settled its backend and retained its outcome above. Native
        // cancellation still owns a call that has not crossed the start frontier.
        if cancellation.is_cancelled() {
            return Ok(Authorization::Stopped(crate::tools::invocation::terminal(
                cancellation.native_status(ToolCancellationPhase::BeforeStart),
            )));
        }
        if let Some(reason) = deny {
            return Ok(Authorization::Stopped(crate::tools::invocation::terminal(
                ToolExecutionStatus::Denied { reason },
            )));
        }
    }
    crate::tools::invocation::authorize(lifecycle, &view, cancellation)
        .await
        .map_err(CanonicalCommitError::Interaction)
}

#[cfg(test)]
mod tests;

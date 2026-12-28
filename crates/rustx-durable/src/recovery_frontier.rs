//! The persisted recovery frontier.
//!
//! The frontier is the result of folding the Event Journal from its first
//! fact through one exact sequence. The Journal append transaction advances
//! it atomically with the fact it covers, so a reopened conversation folds
//! only the facts after it (normally none) instead of its whole history.
//!
//! Its size is bounded by concurrently open work, never by history: closed
//! attempts, settled tool repairs, published background executions and
//! terminal subagents leave it. Known tool outcomes are retained as the
//! sequence of their durable outcome fact, not as a copy of the result, so
//! the frontier never duplicates tool output.
//!
//! The frontier names the Journal row it covers (`through`, `through_event`)
//! and the rows of every open item it references; recovery verifies those
//! rows before trusting it and fails closed when they disagree.
use chrono::{DateTime, Utc};
use rustx_types::events::types::SubagentOwnershipKind;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ConversationStoreError;
use crate::store::canonical::CanonicalToolResultOwner;
use rustx_types::events::types::{AttemptFailure, RuntimeEvent, RuntimeEventEnvelope};
use rustx_types::message::types::{InboundKind, MessageBlock, UserMessageBlock, UserSource};
use rustx_types::runtime::identity::{
    AttemptId, ConversationId, EventId, MessageId, RequestId, SubagentId, ToolCallId,
    ToolExecutionId, ToolId,
};
use rustx_types::runtime::types::RuntimeError;

/// One non-terminal attempt and the Journal row that opened it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrontierAttempt {
    /// The sequence of the attempt's `AttemptStarted` fact.
    pub started: u64,
    pub evidence: AttemptEvidence,
}

/// One tool call whose canonical `ToolResult` may still need repair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrontierRepair {
    pub attempt: AttemptId,
    pub call: ToolCallId,
    pub tool_id: ToolId,
    /// The sequence of the durable outcome fact, or `None` while the started
    /// call's external outcome is unknown.
    pub outcome: Option<u64>,
}

/// The Journal fold through [`RecoveryFrontier::through`].
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryFrontier {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_boundary: Option<crate::hooks::StopBoundary>,
    /// The last folded Journal sequence; zero before the first fact.
    pub through: u64,
    /// The identity of the Journal row at `through`.
    #[serde(default, rename = "event", skip_serializing_if = "Option::is_none")]
    pub through_event: Option<EventId>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attempts: BTreeMap<AttemptId, FrontierAttempt>,
    /// Ordered by owning attempt, then call id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repairs: Vec<FrontierRepair>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub background: BTreeMap<ToolExecutionId, BackgroundEvidence>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub subagents: BTreeMap<SubagentId, SubagentEvidence>,
    #[serde(
        default,
        rename = "attempt_ordinal",
        skip_serializing_if = "Option::is_none"
    )]
    pub highest_attempt_ordinal: Option<u64>,
    #[serde(default, rename = "subagent_ordinal", skip_serializing_if = "is_zero")]
    pub highest_subagent_ordinal: u64,
    #[serde(default, rename = "saw_attempt", skip_serializing_if = "is_false")]
    pub saw_any_attempt: bool,
    #[serde(
        default,
        rename = "unanswered",
        skip_serializing_if = "Option::is_none"
    )]
    pub unanswered_adopted_turn: Option<(MessageId, Option<rustx_types::goal::GoalRef>)>,
    #[serde(
        default,
        rename = "queued_goal",
        skip_serializing_if = "Option::is_none"
    )]
    pub unadopted_goal_round: Option<(MessageId, rustx_types::goal::GoalRef)>,
    /// Journal row that started the latest primary request.
    #[serde(rename = "primary", skip_serializing_if = "Option::is_none")]
    pub latest_primary_request: Option<u64>,
    /// Exact unresolved adoption task. Latest Human wins; the first delegated
    /// input is kept only while no task has been selected. Notice-only batches
    /// do not erase it. Cleared only when the obligation is consumed.
    #[serde(rename = "task", skip_serializing_if = "Option::is_none")]
    pub continuation_task: Option<ContinuationTaskPointer>,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // Serde predicates receive a reference.
fn is_zero(value: &u64) -> bool {
    *value == 0
}

#[allow(clippy::trivially_copy_pass_by_ref)] // Serde predicates receive a reference.
fn is_false(value: &bool) -> bool {
    !*value
}

/// Which canonical provenance established the current task winner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskProvenanceKind {
    Human,
    Delegated,
}

/// Journal row and canonical identity of the unresolved adoption task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContinuationTaskPointer {
    #[serde(rename = "id")]
    pub message_id: MessageId,
    pub kind: TaskProvenanceKind,
    /// Sequence of the `InboundTurnAdopted` fact that established this winner.
    #[serde(rename = "at")]
    pub source_sequence: u64,
}

pub fn message_task_kind(
    message: &UserMessageBlock,
    verified_fleet: impl FnOnce(&MessageId) -> Result<bool, ConversationStoreError>,
) -> Result<Option<TaskProvenanceKind>, ConversationStoreError> {
    if message.kind != InboundKind::Message {
        return Ok(None);
    }
    Ok(match message.source {
        UserSource::Human => Some(TaskProvenanceKind::Human),
        UserSource::Agent { .. } | UserSource::Session { .. } => {
            Some(TaskProvenanceKind::Delegated)
        }
        UserSource::Fleet if verified_fleet(&message.id)? => Some(TaskProvenanceKind::Delegated),
        _ => None,
    })
}

/// Select a replacement in canonical adoption order. Only Human input can
/// replace an established task, including a delegation earlier in this batch.
pub fn batch_task(
    adopted: &[MessageBlock],
    has_task: bool,
    verified_fleet: impl Fn(&MessageId) -> Result<bool, ConversationStoreError>,
) -> Result<Option<&UserMessageBlock>, ConversationStoreError> {
    let mut winner = None;
    for block in adopted {
        let MessageBlock::User(message) = block else {
            continue;
        };
        if (has_task || winner.is_some()) && message.source != UserSource::Human {
            continue;
        }
        if message_task_kind(message, &verified_fleet)?.is_some() {
            winner = Some(message);
        }
    }
    Ok(winner)
}

impl RecoveryFrontier {
    /// The last Journal sequence this frontier covers.
    #[must_use]
    pub fn through(&self) -> u64 {
        self.through
    }

    /// The identity of the Journal row at [`Self::through`].
    #[must_use]
    pub fn through_event(&self) -> Option<&EventId> {
        self.through_event.as_ref()
    }

    /// Folds one unresolved adoption batch into the constant-size task winner.
    ///
    /// A Human in this batch replaces any earlier winner. A delegated input is
    /// recorded only while no task has been selected, and only the first such
    /// input. A notice-only batch leaves the current winner unchanged.
    pub fn reduce_adoption_task(
        &mut self,
        source_sequence: u64,
        adopted: &[MessageBlock],
        verified_fleet: impl Fn(&MessageId) -> Result<bool, ConversationStoreError>,
    ) -> Result<(), ConversationStoreError> {
        if let Some(message) =
            batch_task(adopted, self.continuation_task.is_some(), verified_fleet)?
        {
            self.continuation_task = Some(ContinuationTaskPointer {
                message_id: message.id.clone(),
                kind: if message.source == UserSource::Human {
                    TaskProvenanceKind::Human
                } else {
                    TaskProvenanceKind::Delegated
                },
                source_sequence,
            });
        }
        Ok(())
    }

    /// Encodes the frontier for its durable column.
    ///
    /// # Errors
    ///
    /// Returns the encoder failure.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decodes a durable frontier.
    ///
    /// # Errors
    ///
    /// Returns the decoder failure for a malformed or unknown frontier shape.
    pub fn decode(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }

    /// The canonical `ToolResult` whose primary owner a fold of `envelope`
    /// needs: only a recovery repair commit carries no attempt identity.
    #[must_use]
    pub fn owner_query(envelope: &RuntimeEventEnvelope) -> Option<(&MessageId, &ToolCallId)> {
        match (&envelope.attempt_id, &envelope.event) {
            (
                None,
                RuntimeEvent::ToolMessageCommitted {
                    message_id,
                    tool_call_id,
                },
            ) => Some((message_id, tool_call_id)),
            _ => None,
        }
    }

    fn repair_index(&self, attempt: &AttemptId, call: &ToolCallId) -> Result<usize, usize> {
        self.repairs
            .binary_search_by(|entry| (&entry.attempt, &entry.call).cmp(&(attempt, call)))
    }

    fn set_repair(&mut self, repair: FrontierRepair) {
        match self.repair_index(&repair.attempt, &repair.call) {
            Ok(index) => self.repairs[index] = repair,
            Err(index) => self.repairs.insert(index, repair),
        }
    }

    fn remove_repair(&mut self, attempt: &AttemptId, call: &ToolCallId) -> Option<FrontierRepair> {
        self.repair_index(attempt, call)
            .ok()
            .map(|index| self.repairs.remove(index))
    }

    fn note_attempt(&mut self, conversation: &ConversationId, attempt_id: &AttemptId) {
        self.saw_any_attempt = true;
        if let Some(ordinal) = attempt_id.conversation_ordinal(conversation) {
            self.highest_attempt_ordinal = Some(
                self.highest_attempt_ordinal
                    .map_or(ordinal, |seen| seen.max(ordinal)),
            );
        }
    }

    fn current_attempt_mut(
        &mut self,
        conversation: &ConversationId,
        envelope: &RuntimeEventEnvelope,
    ) -> Option<&mut AttemptEvidence> {
        let attempt_id = envelope.attempt_id.clone()?;
        self.note_attempt(conversation, &attempt_id);
        self.attempts
            .get_mut(&attempt_id)
            .map(|attempt| &mut attempt.evidence)
    }

    fn note_known_tool_outcome(&mut self, attempt_id: &AttemptId) {
        let outstanding_unknown = self
            .repairs
            .iter()
            .any(|repair| repair.attempt == *attempt_id && repair.outcome.is_none());
        let Some(attempt) = self.attempts.get_mut(attempt_id) else {
            return;
        };
        if attempt.evidence.tools == ToolExternalSummary::UnknownIrreversible {
            return;
        }
        attempt.evidence.tools = if outstanding_unknown {
            ToolExternalSummary::UnknownOutstanding
        } else {
            ToolExternalSummary::AllOutcomesKnown
        };
    }

    fn decides_the_turn(event: &RuntimeEvent) -> bool {
        !matches!(
            event,
            RuntimeEvent::AttemptFailed {
                error: AttemptFailure::Runtime {
                    error: RuntimeError::RestartInterrupted { .. }
                },
                ..
            }
        )
    }

    /// Folds one durable event into the unresolved working set.
    ///
    /// `owner` is the verified primary owner of the canonical `ToolResult` named
    /// by [`Self::owner_query`], when that query applies and the result has
    /// one. The caller must fold contiguous Journal facts in order.
    #[allow(clippy::too_many_lines)]
    pub fn fold(
        &mut self,
        conversation: &ConversationId,
        envelope: &RuntimeEventEnvelope,
        owner: Option<&CanonicalToolResultOwner>,
    ) {
        self.through = envelope.sequence;
        self.through_event = Some(envelope.event_id.clone());
        match &envelope.event {
            RuntimeEvent::HookStopBoundary { boundary } => {
                self.stop_boundary = boundary.as_deref().cloned();
            }
            RuntimeEvent::AttemptStarted { attempt_id } => {
                self.note_attempt(conversation, attempt_id);
                self.attempts
                    .entry(attempt_id.clone())
                    .or_insert(FrontierAttempt {
                        started: envelope.sequence,
                        evidence: AttemptEvidence {
                            request: ExternalRequestLifecycle::NeverStarted,
                            last_started_request: None,
                            tools: ToolExternalSummary::default(),
                            last_accepted_assistant: None,
                        },
                    });
            }
            RuntimeEvent::Goal {
                fact:
                    rustx_types::goal::GoalFact::RoundAdmitted {
                        message_id,
                        current,
                        ..
                    },
            } => {
                self.unadopted_goal_round = Some((message_id.clone(), current.clone()));
            }
            RuntimeEvent::InboundTurnAdopted { message_ids } => {
                if let Some(last) = message_ids.last() {
                    let goal = self
                        .unadopted_goal_round
                        .as_ref()
                        .and_then(|(id, goal)| message_ids.contains(id).then(|| goal.clone()));
                    if goal.is_some() {
                        self.unadopted_goal_round = None;
                    }
                    self.unanswered_adopted_turn = Some((last.clone(), goal));
                }
                for attempt in self.attempts.values_mut() {
                    attempt.evidence.last_started_request = None;
                }
            }
            RuntimeEvent::AttemptCompleted { attempt_id, .. }
            | RuntimeEvent::AttemptCancelled { attempt_id, .. }
            | RuntimeEvent::AttemptTimedOut { attempt_id }
            | RuntimeEvent::AttemptLimitExceeded { attempt_id, .. }
            | RuntimeEvent::AttemptFailed { attempt_id, .. } => {
                self.note_attempt(conversation, attempt_id);
                if Self::decides_the_turn(&envelope.event) {
                    self.unanswered_adopted_turn = None;
                    self.continuation_task = None;
                }
                self.attempts.remove(attempt_id);
            }
            RuntimeEvent::ModelRequestStarted {
                owner: crate::model::snapshot::ModelRequestOwner::Agent { .. },
                request_id,
                ..
            } => {
                self.latest_primary_request = Some(envelope.sequence);
                self.unanswered_adopted_turn = None;
                self.continuation_task = None;
                if let Some(attempt) = self.current_attempt_mut(conversation, envelope) {
                    attempt.request = ExternalRequestLifecycle::StartedOutcomeUnknown {
                        request_id: request_id.clone(),
                    };
                    attempt.last_started_request = Some(request_id.clone());
                }
            }
            RuntimeEvent::ModelRequestCompleted {
                owner: crate::model::snapshot::ModelRequestOwner::Agent { .. },
                ..
            }
            | RuntimeEvent::ModelRequestFailed {
                owner: crate::model::snapshot::ModelRequestOwner::Agent { .. },
                ..
            } => {
                if let Some(attempt) = self.current_attempt_mut(conversation, envelope) {
                    let completed =
                        matches!(&envelope.event, RuntimeEvent::ModelRequestCompleted { .. });
                    let outcome = if completed {
                        RequestOutcome::Completed
                    } else {
                        RequestOutcome::Failed
                    };
                    attempt.request = match &attempt.request {
                        ExternalRequestLifecycle::StartedOutcomeUnknown { request_id } => {
                            ExternalRequestLifecycle::StartedOutcomeKnown {
                                request_id: Some(request_id.clone()),
                                outcome,
                            }
                        }
                        ExternalRequestLifecycle::StartedOutcomeKnown {
                            request_id,
                            outcome: _,
                        } => ExternalRequestLifecycle::StartedOutcomeKnown {
                            request_id: request_id.clone(),
                            outcome,
                        },
                        ExternalRequestLifecycle::NeverStarted => {
                            ExternalRequestLifecycle::StartedOutcomeKnown {
                                request_id: None,
                                outcome,
                            }
                        }
                    };
                }
            }
            RuntimeEvent::AssistantMessageCommitted {
                message_id,
                aborted: false,
            } => {
                if let Some(attempt) = envelope.attempt_id.as_ref()
                    && let Some(open) = self.attempts.get_mut(attempt)
                {
                    open.evidence.last_accepted_assistant = Some(message_id.clone());
                }
            }
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id,
                tool_id,
            } => {
                if let Some(attempt) = envelope.attempt_id.clone() {
                    if let Some(open) = self.attempts.get_mut(&attempt) {
                        open.evidence.tools = match open.evidence.tools {
                            ToolExternalSummary::NeverStarted
                            | ToolExternalSummary::AllOutcomesKnown => {
                                ToolExternalSummary::UnknownOutstanding
                            }
                            other => other,
                        };
                    }
                    self.set_repair(FrontierRepair {
                        attempt,
                        call: tool_call_id.clone(),
                        tool_id: tool_id.clone(),
                        outcome: None,
                    });
                }
            }
            RuntimeEvent::ToolExecutionCompleted {
                tool_call_id,
                tool_id,
                ..
            }
            | RuntimeEvent::ToolExecutionFailed {
                tool_call_id,
                tool_id,
                ..
            } => {
                if let Some(attempt) = envelope.attempt_id.clone() {
                    self.set_repair(FrontierRepair {
                        attempt: attempt.clone(),
                        call: tool_call_id.clone(),
                        tool_id: tool_id.clone(),
                        outcome: Some(envelope.sequence),
                    });
                    self.note_known_tool_outcome(&attempt);
                }
            }
            RuntimeEvent::ToolMessageCommitted {
                message_id,
                tool_call_id,
            } => {
                let owning = if let Some(attempt) = &envelope.attempt_id {
                    Some(attempt.clone())
                } else {
                    owner
                        .filter(|owner| {
                            message_id.as_str()
                                == format!(
                                    "{}-recovered-tool-{tool_call_id}",
                                    owner.assistant_message_id
                                )
                        })
                        .map(|owner| owner.attempt_id.clone())
                };
                if let Some(attempt) = owning {
                    let released = self.remove_repair(&attempt, tool_call_id);
                    let was_unknown = released.is_some_and(|repair| repair.outcome.is_none());
                    if was_unknown && let Some(open) = self.attempts.get_mut(&attempt) {
                        open.evidence.tools = ToolExternalSummary::UnknownIrreversible;
                    }
                }
            }
            RuntimeEvent::BackgroundExecutionCommitted {
                intent,
                execution_id,
                job_id,
                invocation_id,
                tool_id,
                tool_name,
            } => {
                self.background.insert(
                    execution_id.clone(),
                    BackgroundEvidence {
                        intent: *intent,
                        sequence: envelope.sequence,
                        execution_id: execution_id.clone(),
                        job_id: *job_id,
                        invocation_id: invocation_id.clone(),
                        tool_id: tool_id.clone(),
                        tool_name: tool_name.clone(),
                    },
                );
            }
            RuntimeEvent::BackgroundTerminalPublished { execution_id, .. } => {
                self.background.remove(execution_id);
            }
            RuntimeEvent::AgentActivationAdmission { activation_id, .. } => {
                if let Some(ordinal) = activation_id.conversation_ordinal(conversation) {
                    self.highest_subagent_ordinal = self.highest_subagent_ordinal.max(ordinal);
                }
            }
            RuntimeEvent::SubagentOwnershipCommitted {
                admitted_authority: _,
                expires_at,
                task_name: _,
                parent_agent_id: _,
                subagent_id,
                child_agent_id,
                child_conversation_id,
                origin,
                agent,
                definition_digest,
                profile_digest,
                ownership,
                workspace,
            } => {
                if let Some(ordinal) = subagent_id.conversation_ordinal(conversation) {
                    self.highest_subagent_ordinal = self.highest_subagent_ordinal.max(ordinal);
                }
                self.subagents.insert(
                    subagent_id.clone(),
                    SubagentEvidence {
                        subagent_id: subagent_id.clone(),
                        child_agent_id: child_agent_id.clone(),
                        child_conversation_id: child_conversation_id.clone(),
                        origin: origin.clone(),
                        agent: agent.clone(),
                        definition_digest: definition_digest.clone(),
                        profile_digest: profile_digest.clone(),
                        ownership: *ownership,
                        started_at: envelope.timestamp,
                        expires_at: *expires_at,
                        workspace: workspace.clone(),
                    },
                );
            }
            RuntimeEvent::SubagentTerminalPublished { subagent_id, .. }
            | RuntimeEvent::SubagentTerminalSettled { subagent_id, .. } => {
                if let Some(ordinal) = subagent_id.conversation_ordinal(conversation) {
                    self.highest_subagent_ordinal = self.highest_subagent_ordinal.max(ordinal);
                }
                self.subagents.remove(subagent_id);
            }
            _ => {
                if let Some(attempt_id) = envelope.attempt_id.as_ref() {
                    self.note_attempt(conversation, attempt_id);
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ExternalRequestLifecycle {
    /// No `ModelRequestStarted` ever committed for this attempt. Only this
    /// state is eligible for the Class-B "no external start" continuation.
    NeverStarted,
    /// The request start committed; no durable outcome followed. The
    /// provider may or may not have executed the request.
    StartedOutcomeUnknown {
        /// The in-flight request.
        request_id: RequestId,
    },
    /// The request start committed and the provider outcome is durably
    /// known. This is **never** convertible back to `NeverStarted`.
    ///
    /// The `request_id` is `None` only for the journal anomaly of a durable
    /// outcome with no start fact; the outcome is still durably known and
    /// still proves external work happened.
    StartedOutcomeKnown {
        /// The request, when its start fact committed durably.
        request_id: Option<RequestId>,
        /// What the provider outcome was.
        outcome: RequestOutcome,
    },
}

/// The durably known provider outcome of one model request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RequestOutcome {
    /// `ModelRequestCompleted` committed durably.
    Completed,
    /// `ModelRequestFailed` committed durably.
    Failed,
}

/// What durable evidence says about one non-terminal attempt.
///
/// The entry exists only while the attempt is unresolved; the attempt's
/// terminal fact removes it from the fold. It owns the classification-relevant
/// external-history summary of the attempt — the model-request lifecycle and
/// the bounded foreground-tool summary — and nothing else: detailed per-call
/// tool results live in the repair map
/// (`RecoveryEvidence::tool_repairs`) and are released as soon as the
/// canonical `ToolResult` commits, while this summary survives until the
/// attempt terminalizes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptEvidence {
    /// The durable model-request lifecycle of this attempt.
    pub request: ExternalRequestLifecycle,
    /// The last request start belonging to the currently open logical model
    /// step. A later inbound adoption opens a new answer obligation and
    /// clears this boundary until that step actually starts; retaining the
    /// previous request here would let recovery select an audit from an
    /// already completed logical step.
    pub last_started_request: Option<RequestId>,
    /// The bounded summary of the attempt's foreground-tool external history.
    ///
    /// Independent of the per-call repair evidence: it keeps proving that
    /// external tool execution happened — and whether any external outcome
    /// remains unknown — after every detailed entry has been released.
    pub tools: ToolExternalSummary,
    /// The most recent canonical Assistant acceptance attributed to this
    /// attempt, if any. Keeping only the latest identity is sufficient: the
    /// last started request's provisional identity decides whether that
    /// logical step was accepted, while retaining a whole acceptance history
    /// would make recovery memory grow with the conversation.
    pub last_accepted_assistant: Option<MessageId>,
}

/// The external execution lifecycle of one tool call, as retained by the
/// per-call repair map.
///
/// This axis is deliberately separate from the canonical structure lifecycle:
/// a committed canonical `ToolResult` releases the entry entirely, while the
/// owning attempt's [`ToolExternalSummary`] independently remembers that the
/// external execution started.
#[derive(Debug, Clone, PartialEq)]
pub enum ToolExternalLifecycle {
    /// `ToolExecutionStarted` committed; no outcome fact followed. The
    /// external outcome is **unknown**.
    StartedOutcomeUnknown,
    /// A durable outcome fact exists (`ToolExecutionCompleted` or
    /// `ToolExecutionFailed`). Recovery uses this exact result, never an
    /// invented one.
    OutcomeKnown(Box<rustx_types::tools::types::ToolExecutionResult>),
}

/// The bounded summary of one attempt's foreground-tool external execution
/// history.
///
/// The summary answers the classification questions — did external tool work
/// start, is any external outcome still unknown — **without** retaining every
/// historical `ToolExecutionResult`. It is monotonic during the fold:
/// `NeverStarted` can move into a started state, but a started state can
/// never move back to "never externally started".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum ToolExternalSummary {
    /// No `ToolExecutionStarted` and no durable tool outcome ever committed
    /// for this attempt. Only this state is consistent with Class B's "no
    /// `ToolExecutionStarted` ever" requirement.
    #[default]
    NeverStarted,
    /// External tool execution happened and every started call's outcome is
    /// durably known (`ToolExecutionCompleted`/`ToolExecutionFailed`).
    AllOutcomesKnown,
    /// External tool execution happened; at least one started call currently
    /// has no durable outcome (an outstanding repair-map entry).
    UnknownOutstanding,
    /// External tool execution happened; a started call whose outcome was
    /// unknown had its canonical `ToolResult` committed. The external outcome
    /// of that call can never become durably known — the recovery
    /// `OutcomeUnknown` shape is a canonical representation that the old
    /// outcome remains unknowable, never evidence that it became known — so
    /// the attempt keeps an unknown outcome until it terminalizes, even when
    /// a durable outcome of a *different* call would otherwise resolve every
    /// outstanding repair entry.
    UnknownIrreversible,
}

/// What durable evidence says about one tool execution of one attempt, kept
/// **only while that call may still need canonical repair**.
///
/// The evidence is keyed by its owning attempt **and** call id: the durable
/// authority does not guarantee `ToolCallId` uniqueness across the whole
/// conversation lifetime (providers mint call ids; only each provider response
/// is uniqueness-checked), so events of historical attempts must never
/// alias the current unresolved call.
///
/// Absence from the repair map means "this call needs no further canonical
/// repair"; the owning attempt's [`ToolExternalSummary`] separately remembers
/// the historical external execution.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolRepairEvidence {
    /// The executed tool.
    pub tool_id: ToolId,
    /// The external execution lifecycle, whose exact result (or honest
    /// unknown) is required to produce the missing canonical `ToolResult`.
    pub lifecycle: ToolExternalLifecycle,
}

/// What durable evidence says about one detached background execution whose
/// terminal publication is not committed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackgroundEvidence {
    pub intent: rustx_types::tools::background::JobIntent,
    /// Durable event sequence is the semantic acceptance order.
    pub sequence: u64,
    /// The detached execution identity.
    pub execution_id: ToolExecutionId,
    /// The model-facing Job handle.
    pub job_id: rustx_types::runtime::identity::JobId,
    /// The native invocation that transferred ownership to this Job.
    pub invocation_id: rustx_types::tools::types::ToolInvocationId,
    /// The executed tool.
    pub tool_id: ToolId,
    /// The model-facing tool name frozen at dispatch time.
    pub tool_name: String,
}

/// What durable evidence says about one owned subagent child whose
/// terminal publication is not committed (Issue #60).
///
/// A v1 child is one-shot process-local work: the evidence exists so a
/// restart can settle the ownership honestly as interrupted, never to
/// reattach to or replay the old child process.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubagentEvidence {
    /// The owned subagent identity.
    pub subagent_id: SubagentId,
    /// The child agent identity (the provenance its successful result
    /// would have carried).
    pub child_agent_id: rustx_types::runtime::identity::AgentId,
    /// The child's own durable conversation identity.
    pub child_conversation_id: ConversationId,
    /// The model-issued tool call that delegated the work.
    pub origin: rustx_types::runtime::subagent::AgentActivationOrigin,
    /// The canonical named-agent identity frozen at start (Issue #144).
    pub agent: String,
    /// The deterministic definition digest frozen at start (Issue #144).
    ///
    /// Recovery reports the definition the child *actually* started with,
    /// never the definition the current catalog happens to hold for that
    /// name.
    pub definition_digest: String,
    /// The deterministic **effective execution profile** digest frozen at
    /// start (Issue #258).
    ///
    /// Read from the durable ownership fact for the same reason: an
    /// authorized invocation override may have specialized this child away
    /// from the role's defaults, and neither the current role definition nor
    /// the current resource generation can reproduce that decision.
    pub profile_digest: String,
    /// The terminal domain frozen at child admission. Recovery must preserve
    /// this boundary: a Workflow child is settled directly and never turned
    /// into a parent inbound notification.
    pub ownership: SubagentOwnershipKind,
    /// The ownership event timestamp, retained as the immutable start time
    /// of the recovered registry projection.
    pub started_at: DateTime<Utc>,
    /// Immutable native expiry including earlier ancestor deadlines.
    pub expires_at: DateTime<Utc>,
    /// The Session execution binding frozen before ownership committed.
    pub workspace: std::path::PathBuf,
}

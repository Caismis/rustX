//! Finite own lifecycle evidence from original native J and captured C headers.
use super::TraceProjection;
use crate::durable::ConversationStoreError;
use crate::durable::observation::{
    TraceFactData as D, TraceFactHeader, TraceFactKind as K, TraceTerminalClass,
};
use crate::observation::trace::bounds::TracePreview;
use crate::observation::trace::types::{
    TraceArtifact, TraceCursor, TraceFieldSource, TraceGeneration, TraceKind, TraceLocation,
    TraceState, TraceTiming, TraceToolCall, TraceToolSummary,
};

pub(super) struct AnchorFacts {
    pub id: String,
    pub position: TraceCursor,
    pub location: TraceLocation,
    pub kind: TraceKind,
    pub state: TraceState,
    pub timing: TraceTiming,
    pub preview: Option<TracePreview>,
    pub calls: Vec<TraceToolCall>,
    pub native_id: Option<String>,
    pub agent_id: Option<crate::runtime::identity::AgentId>,
    pub activation_id: Option<crate::runtime::identity::SubagentId>,
    pub activation_origin: Option<crate::runtime::subagent::AgentActivationOrigin>,
    pub originating_tool_call_id: Option<crate::runtime::identity::ToolCallId>,
    pub message_id: Option<crate::runtime::identity::MessageId>,
    pub attachments: Vec<TraceArtifact>,
    pub tool: Option<TraceToolSummary>,
    pub context: Option<crate::observation::trace::TraceContextPresentation>,
    pub request: Option<AnchorRequest>,
    pub compaction: Option<crate::observation::trace::types::TraceCompaction>,
    pub has_detail: bool,
    pub truncated: bool,
    pub fields: Vec<TraceFieldSource>,
    pub collections: Vec<crate::observation::cut::CollectionFrontier>,
    pub configuration: Option<crate::runtime::configuration_commit::ConfigurationChange>,
}
pub(super) struct AnchorRequest {
    pub start_sequence: u64,
    pub retry_number: Option<u32>,
    pub request_id: Option<crate::runtime::identity::RequestId>,
    pub assistant_message_id: Option<crate::runtime::identity::MessageId>,
    pub failure_kind: Option<crate::model::error::ModelErrorKind>,
    pub usage: Option<crate::model::types::ModelUsage>,
    pub generation: Option<TraceGeneration>,
}
impl AnchorFacts {
    fn from_header(header: &TraceFactHeader) -> Self {
        Self {
            id: format!("trace:{}", header.sequence),
            position: TraceCursor::at(header.sequence),
            location: header.location.clone(),
            kind: TraceKind::Step,
            state: TraceState::Incomplete,
            timing: TraceTiming {
                started_at: header.timestamp,
                ended_at: None,
                duration_ms: None,
            },
            preview: None,
            calls: Vec::new(),
            native_id: None,
            agent_id: None,
            activation_id: None,
            activation_origin: None,
            originating_tool_call_id: None,
            message_id: None,
            attachments: Vec::new(),
            tool: None,
            context: None,
            request: None,
            compaction: None,
            has_detail: false,
            truncated: false,
            fields: header.fields.clone(),
            collections: Vec::new(),
            configuration: None,
        }
    }
    pub(super) fn canonical(
        &mut self,
        summary: crate::durable::observation::TraceCanonicalSummary,
    ) {
        if summary.aborted {
            self.state = TraceState::Interrupted;
        }
        self.preview = summary.preview;
        self.message_id = summary.identity;
        self.calls = summary.calls;
        self.attachments = summary.attachments;
        self.fields.extend(summary.fields);
        self.collections.extend(summary.collections);
        self.truncated |= summary.truncated;
    }
    fn terminal(&mut self, ending: Option<TraceFactHeader>, anchor: u64) {
        let Some(end) = ending.filter(|end| end.sequence > anchor) else {
            return;
        };
        let D::Terminal(terminal) = end.fact else {
            return;
        };
        if self.kind == TraceKind::Compaction
            && end.kind == K::CompactionCompleted
            && let Some(crate::durable::observation::TraceBootstrapFact::CompactionCompleted {
                reading,
            }) = end.bootstrap
            && let Some(preview) = reading.projection_head.summary_preview
        {
            // The matched original Completed J already owns this finite
            // projection summary. Never substitute the current projection head
            // or a canonical Message for a historical compaction.
            self.truncated |= preview.truncated;
            self.preview = Some(TracePreview {
                text: preview.text,
                truncated: preview.truncated,
            });
        }
        self.state = terminal_state(terminal.class);
        self.timing.ended_at = Some(end.timestamp);
        self.timing.duration_ms =
            u64::try_from((end.timestamp - self.timing.started_at).num_milliseconds()).ok();
        self.fields.extend(end.fields);
        if let Some(request) = &mut self.request {
            request.failure_kind = terminal.failure_kind;
            request.generation = terminal.generation.map(|evidence| {
                crate::observation::trace::generation::generation_metrics(
                    evidence,
                    terminal.usage.as_ref(),
                )
            });
            request.usage = terminal.usage;
        }
        if let Some(tool) = &mut self.tool {
            // Actual J outcome remains positive before its canonical result exists.
            if tool.outcome.is_none() {
                tool.outcome = terminal.tool_outcome;
            }
            if tool.detail.is_none() {
                tool.detail = terminal.detail;
            }
        }
    }
}
pub(super) fn terminal_state(class: TraceTerminalClass) -> TraceState {
    match class {
        TraceTerminalClass::Completed => TraceState::Completed,
        TraceTerminalClass::Failed => TraceState::Failed,
        TraceTerminalClass::Cancelled => TraceState::Cancelled,
        TraceTerminalClass::Skipped => TraceState::Skipped,
        TraceTerminalClass::TimedOut => TraceState::TimedOut,
        TraceTerminalClass::Limited => TraceState::Limited,
        TraceTerminalClass::Denied => TraceState::Denied,
        TraceTerminalClass::OutcomeUnknown => TraceState::OutcomeUnknown,
        TraceTerminalClass::Interrupted => TraceState::Interrupted,
    }
}
impl TraceProjection<'_> {
    pub(super) fn anchor_facts(
        &self,
        anchor: &TraceFactHeader,
    ) -> Result<AnchorFacts, ConversationStoreError> {
        let mut facts = AnchorFacts::from_header(anchor);
        let endings = self.anchor_start(&mut facts, anchor)?;
        let ending = if endings.is_empty() {
            None
        } else {
            self.ending(anchor.sequence, &endings)?
        };
        if let (Some(compaction), Some(end)) = (&mut facts.compaction, &ending) {
            use crate::observation::trace::types::TraceCompactionOutcome as Outcome;
            compaction.outcome = match end.kind {
                K::CompactionCompleted => Some(Outcome::Committed),
                K::CompactionFailed => Some(Outcome::Failed),
                K::CompactionCancelled => Some(Outcome::Cancelled),
                K::CompactionSkipped => Some(Outcome::Skipped),
                _ => None,
            };
        }
        facts.terminal(ending, anchor.sequence);
        if facts.compaction.is_some()
            && let Some(update) = self.ending(anchor.sequence, &[K::CompactionOperationUpdated])?
            && let D::CompactionStatus { status } = update.fact
        {
            use crate::context::operation::CompactionOperationPhase as Phase;
            use crate::observation::trace::types::TraceCompactionOutcome as Outcome;
            let compaction = facts.compaction.as_mut().expect("compaction anchor");
            // A Committed status is not a substitute for its actual Completed fact.
            if compaction.outcome.is_none() {
                compaction.outcome = match status.phase {
                    Phase::Failed => Some(Outcome::Failed),
                    Phase::Cancelled => Some(Outcome::Cancelled),
                    Phase::Superseded => Some(Outcome::Superseded),
                    Phase::NoEffect => Some(Outcome::NoEffect),
                    _ => None,
                };
                if let Some(outcome) = compaction.outcome {
                    facts.state = match outcome {
                        Outcome::Failed => TraceState::Failed,
                        Outcome::Cancelled => TraceState::Cancelled,
                        _ => TraceState::Completed,
                    };
                    facts.timing.ended_at = Some(update.timestamp);
                    facts.timing.duration_ms = u64::try_from(
                        (update.timestamp - facts.timing.started_at).num_milliseconds(),
                    )
                    .ok();
                }
            }
            compaction.status = Some(status);
        }
        if matches!(anchor.fact, D::ToolRequest { .. }) {
            if let Some(outcome) = facts.tool.as_ref().and_then(|tool| tool.outcome) {
                use crate::observation::trace::types::TraceToolOutcome as O;
                facts.state = match outcome {
                    O::Success => TraceState::Completed,
                    O::Failed => TraceState::Failed,
                    O::Denied => TraceState::Denied,
                    O::Cancelled => TraceState::Cancelled,
                    O::TimedOut => TraceState::TimedOut,
                    O::OutcomeUnknown => TraceState::OutcomeUnknown,
                };
            }
            if let Some(result) = self.ending(anchor.sequence, &[K::ToolMessageCommitted])? {
                facts.timing.ended_at = Some(result.timestamp);
                facts.timing.duration_ms =
                    u64::try_from((result.timestamp - facts.timing.started_at).num_milliseconds())
                        .ok();
            }
        }
        Ok(facts)
    }
    fn workflow_nodes(
        &self,
        facts: &mut AnchorFacts,
        sequence: u64,
    ) -> Result<(), ConversationStoreError> {
        let nodes = self
            .store
            .observation_workflow_nodes(self.cut()?, sequence, 0, 0)?;
        facts.preview = Some(TracePreview::of(nodes.workflow_id.as_str()));
        if let Some(parent) = nodes.parent_sequence {
            facts.location = self
                .anchor_facts(&self.inspection_anchor(parent)?)?
                .location;
        }
        facts
            .collections
            .push(crate::observation::cut::CollectionFrontier {
                domain: format!("trace.records.{sequence}.workflow.nodes"),
                revision: nodes.revision,
                total: nodes.total,
                loaded: 0,
                next_offset: (nodes.total > 0).then_some(0),
            });
        facts.has_detail = true;
        Ok(())
    }
    #[allow(clippy::too_many_lines)] // Keep the exhaustive native Trace start vocabulary together.
    fn anchor_start(
        &self,
        facts: &mut AnchorFacts,
        anchor: &TraceFactHeader,
    ) -> Result<Vec<K>, ConversationStoreError> {
        let endings = match &anchor.fact {
            D::AttemptStart => {
                facts.kind = TraceKind::Attempt;
                vec![
                    K::AttemptCompleted,
                    K::AttemptFailed,
                    K::AttemptCancelled,
                    K::AttemptTimedOut,
                    K::AttemptLimitExceeded,
                ]
            }
            D::StepStart => vec![K::TurnCompleted],
            D::Adoption {
                total,
                classification,
                unanimous_agent,
                ..
            } => {
                facts.kind = match classification {
                    crate::durable::observation::TraceAdoptionClass::Human => TraceKind::User,
                    crate::durable::observation::TraceAdoptionClass::Context => TraceKind::Context,
                };
                facts.state = TraceState::Completed;
                facts.has_detail = *total > 0;
                facts.truncated = *total > 8;
                facts.agent_id.clone_from(unanimous_agent);
                if facts.location.attempt_id.is_none()
                    && facts.location.attempt_id_source.is_none()
                    && let Some(next) = self.next_attempt(anchor.sequence)?
                {
                    facts.location = next.location;
                }
                Vec::new()
            }
            D::ContextContribution {
                ledger_position,
                producer,
            } => {
                facts.kind = TraceKind::Context;
                facts.state = TraceState::Completed;
                if let Some(position) = ledger_position {
                    let canonical = self
                        .store
                        .observation_trace_canonical_summary(self.cut()?, *position)?;
                    let context =
                        crate::observation::trace::TraceContextPresentation::from_canonical(
                            canonical,
                            producer.clone(),
                            true,
                        )?;
                    facts.message_id.clone_from(&context.message_id);
                    facts.preview.clone_from(&context.preview);
                    facts.truncated = context.truncated;
                    facts.has_detail = true;
                    facts.context = Some(context);
                }
                Vec::new()
            }
            request @ D::RequestStart { .. } => request_start(facts, request),
            D::AssistantCommit { ledger_position } => {
                facts.kind = TraceKind::Assistant;
                facts.state = TraceState::Completed;
                facts.has_detail = true;
                facts.canonical(
                    self.store
                        .observation_trace_canonical_summary(self.cut()?, *ledger_position)?,
                );
                Vec::new()
            }
            D::ToolStart { .. } | D::ToolRequest { .. } => {
                self.tool_start(facts, anchor)?;
                vec![K::ToolExecutionCompleted, K::ToolExecutionFailed]
            }
            D::CompactionStart { native_id, mode } => {
                compaction_start(facts, native_id.as_deref(), *mode)
            }
            D::BackgroundStart {
                native_id,
                originating_tool_call_id,
            } => {
                facts.kind = TraceKind::Background;
                facts.native_id.clone_from(native_id);
                facts
                    .originating_tool_call_id
                    .clone_from(originating_tool_call_id);
                vec![K::BackgroundTerminalPublished]
            }
            subagent @ D::SubagentStart { .. } => subagent_start(facts, subagent),
            D::WorkflowStart {
                native_id,
                originating_tool_call_id,
            } => {
                facts.kind = TraceKind::Workflow;
                facts.native_id.clone_from(native_id);
                facts
                    .originating_tool_call_id
                    .clone_from(originating_tool_call_id);
                self.workflow_nodes(facts, anchor.sequence)?;
                vec![
                    K::WorkflowCompleted,
                    K::WorkflowFailed,
                    K::WorkflowCancelled,
                ]
            }
            D::InteractionStart { native_id } => {
                facts.kind = TraceKind::Interaction;
                facts.native_id.clone_from(native_id);
                vec![K::InteractionSettled]
            }
            D::Hook {
                run,
                outcome,
                disposition,
            } => {
                use rustx_types::hooks::{HookDecision, HookOutcome};
                facts.kind = TraceKind::Hook;
                facts.state = TraceState::Pending;
                facts.preview = Some(TracePreview::of(&run.scoped_rule_id));
                facts.native_id = Some(run.run_id.clone());
                facts.originating_tool_call_id.clone_from(&run.tool_call_id);
                facts.has_detail = true;
                let settled = if disposition.is_none() {
                    self.ending(anchor.sequence, &[K::HookRunSettled])?
                } else {
                    None
                };
                let (outcome, disposition, at) = match settled.as_ref() {
                    Some(end)
                        if let D::Hook {
                            outcome,
                            disposition,
                            ..
                        } = &end.fact =>
                    {
                        facts.fields.extend(end.fields.iter().cloned());
                        (outcome, disposition, end.timestamp)
                    }
                    _ => (outcome, disposition, anchor.timestamp),
                };
                if disposition.is_some() {
                    facts.timing.ended_at = Some(at);
                    facts.timing.duration_ms =
                        u64::try_from((at - anchor.timestamp).num_milliseconds()).ok();
                    facts.state = match outcome {
                        Some(HookOutcome::Returned {
                            reply: HookDecision::Deny { .. },
                        }) => TraceState::Denied,
                        Some(HookOutcome::Returned { .. }) => TraceState::Completed,
                        Some(HookOutcome::TimedOut | HookOutcome::PhaseBudgetExhausted) => {
                            TraceState::TimedOut
                        }
                        Some(HookOutcome::OutcomeUnknown) => TraceState::OutcomeUnknown,
                        Some(HookOutcome::HandlerFailed { .. }) => TraceState::Failed,
                        None => TraceState::Skipped,
                    };
                }
                Vec::new()
            }
            D::Configuration { change } => configuration_start(facts, change),
            D::CanonicalToolCommit { .. } | D::CompactionStatus { .. } | D::Terminal(_) => {
                return Err(ConversationStoreError::InvalidReference(
                    "native fact is not a Trace anchor".into(),
                ));
            }
        };
        Ok(endings)
    }
    fn tool_start(
        &self,
        facts: &mut AnchorFacts,
        anchor: &TraceFactHeader,
    ) -> Result<(), ConversationStoreError> {
        let (D::ToolStart {
            occurrence,
            call_id,
            tool_id,
        }
        | D::ToolRequest {
            occurrence,
            call_id,
            tool_id,
        }) = &anchor.fact
        else {
            return Err(ConversationStoreError::InvalidReference(
                "not a Tool anchor".into(),
            ));
        };
        let started = matches!(anchor.fact, D::ToolStart { .. })
            || self
                .ending(anchor.sequence, &[K::ToolExecutionStarted])?
                .is_some();
        facts.kind = TraceKind::Tool;
        facts.has_detail = true;
        let mut tool = TraceToolSummary {
            call_id: call_id.clone(),
            tool_id: tool_id.clone(),
            occurrence: occurrence.as_ref().map(public_occurrence),
            fields: Vec::new(),
            name: None,
            arguments: None,
            started,
            outcome: None,
            detail: None,
        };
        if let Some(occurrence) = occurrence
            && let Some(summary) = self
                .store
                .observation_trace_tool_result(self.cut()?, occurrence)?
        {
            tool.outcome = summary.tool_outcome;
            tool.detail.clone_from(&summary.tool_detail);
            facts.canonical(summary);
        }
        facts.tool = Some(tool);
        Ok(())
    }
}
fn compaction_start(
    facts: &mut AnchorFacts,
    native_id: Option<&str>,
    mode: crate::context::operation::CompactionMode,
) -> Vec<K> {
    facts.kind = TraceKind::Compaction;
    facts.native_id = native_id.map(str::to_owned);
    facts.has_detail = true;
    facts.compaction = Some(crate::observation::trace::types::TraceCompaction {
        mode,
        status: None,
        outcome: None,
    });
    vec![
        K::CompactionCompleted,
        K::CompactionFailed,
        K::CompactionCancelled,
        K::CompactionSkipped,
    ]
}
/// A Session-level record between Attempts: its own native position, no
/// owning Attempt, Step or request.
fn configuration_start(
    facts: &mut AnchorFacts,
    change: &crate::runtime::configuration_commit::ConfigurationChange,
) -> Vec<K> {
    facts.kind = TraceKind::Configuration;
    facts.state = TraceState::Completed;
    facts.timing.ended_at = Some(facts.timing.started_at);
    facts.timing.duration_ms = Some(0);
    // The retained instructions are read through the record's detail cut.
    facts.has_detail = true;
    facts.configuration = Some(change.clone());
    Vec::new()
}

fn request_start(facts: &mut AnchorFacts, data: &D) -> Vec<K> {
    let D::RequestStart {
        start_sequence,
        retry_number,
        request_id,
        assistant_message_id,
    } = data
    else {
        unreachable!("native Request start classification")
    };
    facts.kind = TraceKind::Request;
    facts.has_detail = true;
    facts.request = Some(AnchorRequest {
        start_sequence: *start_sequence,
        retry_number: *retry_number,
        request_id: request_id.clone(),
        assistant_message_id: assistant_message_id.clone(),
        failure_kind: None,
        usage: None,
        generation: None,
    });
    vec![K::ModelRequestCompleted, K::ModelRequestFailed]
}
fn subagent_start(facts: &mut AnchorFacts, data: &D) -> Vec<K> {
    let D::SubagentStart {
        activation_id,
        agent_id,
        origin,
        agent_preview,
    } = data
    else {
        unreachable!("native Subagent start classification")
    };
    facts.kind = TraceKind::Subagent;
    facts.native_id = activation_id.as_ref().map(ToString::to_string);
    facts.agent_id = Some(agent_id.clone());
    facts.activation_id.clone_from(activation_id);
    facts.activation_origin.clone_from(origin);
    facts.originating_tool_call_id = origin
        .as_ref()
        .and_then(|origin| origin.tool_call_id().cloned());
    facts.preview = Some(agent_preview.clone());
    vec![K::SubagentTerminalPublished, K::SubagentTerminalSettled]
}

pub(super) fn public_occurrence(
    occurrence: &crate::events::types::ToolObservationOccurrence,
) -> crate::observation::tool::RuntimeClientToolOccurrence {
    crate::observation::tool::RuntimeClientToolOccurrence {
        locator: crate::observation::content::CanonicalContentLocator::ByLedgerPosition {
            position: occurrence.ledger_position,
        },
        block_index: occurrence.block_index,
    }
}

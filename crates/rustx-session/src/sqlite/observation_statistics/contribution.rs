use super::{
    ActivityFold, Connection, ConversationStatistics, ConversationTurnClock, NativeFacts,
    RuntimeEvent, RuntimeEventEnvelope, StatisticsLayout, StoreError, TurnExecution, add_count,
    add_usage, params, settle_duration, shared, storage,
};
use rustx_identity::AttemptId;
use rustx_model::generation_evidence::GenerationEvidence;
use rustx_model::types::ModelUsage;

const OBSERVE: u8 = 0;
const START: u8 = 1;
const STEP: u8 = 2;
const REQUEST: u8 = 3;
const OUTCOME: u8 = 4;
const TOOL: u8 = 5;
const COMPLETE: u8 = 6;
const TERMINAL: u8 = 7;

pub struct Contribution {
    kind: u8,
    at: chrono::DateTime<chrono::Utc>,
    clock: Option<ConversationTurnClock>,
    same: u8,
    completed: bool,
    usage: Option<ModelUsage>,
    generation: Option<GenerationEvidence>,
    tool_ms: Option<u64>,
}
impl Contribution {
    pub fn capture(
        facts: &NativeFacts,
        matches_clock: impl Fn(&ConversationStatistics) -> Result<bool, StoreError>,
        event: &RuntimeEventEnvelope,
        attempt: &AttemptId,
        state: &StatisticsLayout,
    ) -> Result<Self, StoreError> {
        let kind = match &event.event {
            RuntimeEvent::AttemptStarted { .. } => START,
            RuntimeEvent::TurnStarted => STEP,
            RuntimeEvent::ModelRequestStarted { .. } => REQUEST,
            RuntimeEvent::ModelRequestCompleted { .. }
            | RuntimeEvent::ModelRequestFailed { .. } => OUTCOME,
            RuntimeEvent::ToolExecutionCompleted { .. }
            | RuntimeEvent::ToolExecutionFailed { .. } => TOOL,
            RuntimeEvent::AttemptCompleted { .. } => COMPLETE,
            RuntimeEvent::AttemptCancelled { .. }
            | RuntimeEvent::AttemptFailed { .. }
            | RuntimeEvent::AttemptTimedOut { .. }
            | RuntimeEvent::AttemptLimitExceeded { .. } => TERMINAL,
            _ => OBSERVE,
        };
        let mut same = 0;
        if matches!(kind, COMPLETE | TERMINAL) {
            if matches_clock(&state.statistics)? {
                same |= 1;
            }
            if matches_clock(&state.local.view.statistics)? {
                same |= 2;
            }
        }
        if kind != START && state.local.view.duration.active.is_some() {
            let matches = if matches!(kind, COMPLETE | TERMINAL) {
                same & 2 != 0
            } else {
                matches_clock(&state.local.view.statistics)?
            };
            if matches {
                same |= 4;
            }
        }
        let clock = if kind == START {
            Some(ConversationTurnClock {
                attempt_id: (attempt.as_str().len() <= super::INLINE_ID_BYTES)
                    .then(|| attempt.clone()),
                attempt_id_deferred: attempt.as_str().len() > super::INLINE_ID_BYTES,
                attempt_id_source: if attempt.as_str().len() > super::INLINE_ID_BYTES {
                    Some(crate::observation::tool::JournalFieldRef {
                        sequence: event.sequence,
                        path: vec!["attempt_id".into()],
                        encoded_bytes: super::super::observation_request_summary::serialized_bytes(
                            attempt,
                        )?,
                    })
                } else {
                    None
                },
                started_at: event.timestamp,
                ended_at: None,
            })
        } else {
            None
        };
        let (usage, generation) = match &event.event {
            RuntimeEvent::ModelRequestCompleted {
                usage, generation, ..
            }
            | RuntimeEvent::ModelRequestFailed {
                usage, generation, ..
            } => (usage.clone(), *generation),
            _ => (None, None),
        };
        Ok(Self {
            kind,
            at: event.timestamp,
            clock,
            same,
            completed: facts.completed_response,
            usage,
            generation,
            tool_ms: facts.tool_span,
        })
    }
    pub fn terminal(&self) -> bool {
        matches!(self.kind, COMPLETE | TERMINAL)
    }
    fn totals(
        &self,
        statistics: &mut ConversationStatistics,
        activity: &mut TurnExecution,
        close: u8,
    ) -> Result<(), StoreError> {
        let mut fold = ActivityFold::default();
        fold.absorb(activity);
        match self.kind {
            START => {
                add_count(&mut statistics.turns, 1)?;
                statistics.latest_turn.clone_from(&self.clock);
            }
            STEP => add_count(&mut statistics.steps, 1)?,
            REQUEST => add_count(&mut statistics.model_requests, 1)?,
            OUTCOME => {
                if self
                    .generation
                    .as_ref()
                    .and_then(GenerationEvidence::time_to_first_output_ms)
                    .is_some()
                {
                    let mut reading = TurnExecution::default();
                    fold.record(&mut reading);
                    add_count(&mut reading.ttft_requests, 1)?;
                }
                fold.request(self.generation.as_ref(), self.usage.as_ref());
                if let Some(usage) = &self.usage {
                    add_count(&mut statistics.requests_with_usage, 1)?;
                    add_usage(&mut statistics.reported_usage, usage);
                }
            }
            TOOL => {
                if let Some(span) = self.tool_ms {
                    fold.tool_span_ms(span);
                }
            }
            COMPLETE => add_count(
                &mut statistics.completed_responses,
                u64::from(self.completed),
            )?,
            _ => {}
        }
        if self.same & close != 0
            && let Some(clock) = &mut statistics.latest_turn
        {
            clock.ended_at = Some(self.at);
        }
        statistics.timing = fold.summary();
        fold.record(activity);
        Ok(())
    }
    pub fn apply(&self, state: &mut StatisticsLayout) -> Result<(), StoreError> {
        let was_shared = shared(state);
        self.totals(&mut state.statistics, &mut state.activity, 1)?;
        if was_shared && self.same & 1 == (self.same & 2) >> 1 {
            state.local.view.statistics.clone_from(&state.statistics);
            state.local.activity.clone_from(&state.activity);
        } else {
            self.totals(
                &mut state.local.view.statistics,
                &mut state.local.activity,
                2,
            )?;
        }
        if self.kind == START {
            if let Some(at) = state
                .local
                .view
                .duration
                .active
                .as_ref()
                .map(|active| active.observed_at)
            {
                settle_duration(&mut state.local, at);
            }
            state.local.view.duration.active =
                Some(crate::observation::statistics::AgentActiveInterval {
                    started_at: self.at,
                    observed_at: self.at,
                    running: false,
                });
        } else if self.same & 4 != 0 {
            if let Some(active) = &mut state.local.view.duration.active {
                active.observed_at = active.observed_at.max(self.at);
            }
            if self.terminal() {
                settle_duration(&mut state.local, self.at);
            }
        }
        Ok(())
    }
}
pub(super) fn clock_matches(
    connection: &Connection,
    statistics: &ConversationStatistics,
    attempt: &AttemptId,
) -> Result<bool, StoreError> {
    let Some(clock) = &statistics.latest_turn else {
        return Ok(false);
    };
    if let Some(id) = &clock.attempt_id {
        return Ok(id == attempt);
    }
    let source = clock
        .attempt_id_source
        .as_ref()
        .ok_or_else(|| storage("native turn clock identity evidence unavailable"))?;
    connection
        .prepare_cached("SELECT (CASE WHEN attempt_id IS NOT NULL THEN attempt_id WHEN attempt_num IS NOT NULL THEN coalesce(wire_conversation_id,rustx_conversation()) || '-attempt-' || attempt_num END)=?2 FROM conversation_entries WHERE wire_sequence=?1")
        .and_then(|mut statement| {
            statement.query_row(params![source.sequence, attempt.as_str()], |row| row.get(0))
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))
}

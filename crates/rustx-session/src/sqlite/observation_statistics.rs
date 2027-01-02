//! Fold statistics on the entries that contribute to them.
use super::{Connection, OptionalExtension, StoreError, params, storage};
use crate::observation::statistics::{ConversationStatistics, ConversationTurnClock};
use crate::reading::TurnExecution;
use crate::response::{add_usage, timing::ActivityFold};
use crate::sqlite::statements::FixedStatements;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
mod contribution;
mod mounted;
pub(super) use mounted::MountedStatistics;
#[cfg(any(test, feature = "test-hooks"))]
use mounted::mount;
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct StatisticsLayout {
    statistics: ConversationStatistics,
    activity: TurnExecution,
    local: LocalStatisticsLayout,
}
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct LocalStatisticsLayout {
    view: crate::observation::statistics::AgentStatistics,
    activity: TurnExecution,
}
fn shared(state: &StatisticsLayout) -> bool {
    state.statistics == state.local.view.statistics && state.activity == state.local.activity
}
fn add_count(total: &mut u64, part: u64) -> Result<(), StoreError> {
    *total = total
        .checked_add(part)
        .ok_or_else(|| storage("native statistics count exceeds representation"))?;
    Ok(())
}
const INLINE_ID_BYTES: usize = 512;
pub(super) const CHECKPOINT_INTERVAL: u64 = 64;
pub(super) const STATISTICS_AT_CUT_SQL: &str =
    "SELECT record->'$.statistics' FROM conversation_entries WHERE wire_sequence=?1";
macro_rules! statistic_kinds {
    ($first:ident) => {
        concat!(
            "(kind_code BETWEEN ",
            journal_key!($first),
            " AND ",
            journal_key!(tool_execution_failed),
            " OR kind_code IN (33,38))"
        )
    };
}
pub(super) use statistic_kinds;

pub(super) const STATISTICS_TAIL_SQL: &str = concat!(
    "SELECT wire_sequence,wire_conversation_id,event_id,attempt_num,attempt_id,turn_num,turn_id,event_timestamp,event_json
    FROM entries INDEXED BY entries_wire WHERE conversation_id=rustx_conversation_row()
      AND wire_sequence>?1 AND wire_sequence<=?2
      AND (attempt_num IS NOT NULL OR attempt_id IS NOT NULL) AND ",
    statistic_kinds!(attempt_started),
    " ORDER BY wire_sequence"
);

pub(super) fn checkpoint(through: u64) -> u64 {
    through - through % CHECKPOINT_INTERVAL
}

pub(super) fn seed(
    connection: &Connection,
    through: u64,
    lineage: bool,
) -> Result<MountedStatistics, StoreError> {
    let checkpoint = checkpoint(through);
    let row_error = |error: rusqlite::Error| super::sqlite_error(&error, error.to_string());
    let initial = if checkpoint == 0 && !lineage {
        StatisticsLayout::default()
    } else if checkpoint == 0 {
        inherited(connection)?
    } else {
        let record: String = connection
            .query_row_cached(STATISTICS_AT_CUT_SQL, [checkpoint], |row| row.get(0))
            .map_err(row_error)?;
        super::decode(&record, "statistics checkpoint")?
    };
    Ok(MountedStatistics::at(through, initial))
}

pub(super) fn layout(
    connection: &Connection,
    through: u64,
    lineage: bool,
) -> Result<MountedStatistics, StoreError> {
    let row_error = |error: rusqlite::Error| super::sqlite_error(&error, error.to_string());
    let checkpoint = checkpoint(through);
    let mut state = seed(connection, through, lineage)?;
    if checkpoint < through {
        let conv_key: String = connection
            .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
            .map_err(row_error)?;
        let mut statement = connection
            .prepare_cached(STATISTICS_TAIL_SQL)
            .map_err(row_error)?;
        let mut rows = statement.query([checkpoint, through]).map_err(row_error)?;
        while let Some(row) = rows.next().map_err(row_error)? {
            let event = super::event_envelope::decode_row(row, 0, &conv_key)?;
            state.replay(connection, &event)?;
        }
    }
    Ok(state)
}

pub(super) fn checkpoint_record(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    record: Option<&str>,
) -> Result<Option<String>, StoreError> {
    if !event.sequence.is_multiple_of(CHECKPOINT_INTERVAL) {
        return Ok(None);
    }
    let mut state = layout(connection, event.sequence - 1, true)?;
    state.replay(connection, event)?;
    let mut record: serde_json::Map<String, serde_json::Value> = record
        .map(|record| super::decode(record, "entry record"))
        .transpose()?
        .unwrap_or_default();
    let checkpoint =
        serde_json::to_value(state.state).map_err(|error| storage(error.to_string()))?;
    record.insert("statistics".into(), checkpoint);
    crate::records::encode(&record, "entry record").map(Some)
}
fn at_cut(connection: &Connection, through: u64) -> Result<StatisticsLayout, StoreError> {
    let actual: u64 = connection
        .prepare_cached("SELECT event_seq FROM conversations WHERE rowid=rustx_conversation_row()")
        .and_then(|mut statement| statement.query_row([], |row| row.get(0)))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    if through > actual {
        return Err(StoreError::InvalidReference(
            "future native statistics cut".into(),
        ));
    }
    Ok(layout(connection, through, true)?.state)
}
pub fn read(connection: &Connection, through: u64) -> Result<ConversationStatistics, StoreError> {
    Ok(at_cut(connection, through)?.statistics)
}
/// The native head and the supplied Journal boundary were already checked in
/// this transaction. Verify the selected self-contained full record.
#[cfg(any(test, feature = "test-hooks"))]
pub fn read_validated(
    validated: &super::observation::ValidatedCut<'_, '_>,
) -> Result<ConversationStatistics, StoreError> {
    Ok(mount(validated)?.state.statistics)
}
pub fn agent_read(
    connection: &Connection,
    through: u64,
) -> Result<crate::observation::statistics::AgentStatistics, StoreError> {
    Ok(at_cut(connection, through)?.local.view)
}

#[must_use]
fn requires_statistics(event: &RuntimeEventEnvelope) -> bool {
    if event.attempt_id.is_none() {
        return false;
    }
    match &event.event {
        RuntimeEvent::ModelRequestStarted { owner, .. }
        | RuntimeEvent::ModelRequestCompleted { owner, .. }
        | RuntimeEvent::ModelRequestFailed { owner, .. } => matches!(
            owner,
            rustx_model::snapshot::ModelRequestOwner::Agent { .. }
        ),
        RuntimeEvent::AttemptStarted { .. }
        | RuntimeEvent::TurnStarted
        | RuntimeEvent::AssistantMessageCommitted { .. }
        | RuntimeEvent::AttemptCompleted { .. }
        | RuntimeEvent::AttemptCancelled { .. }
        | RuntimeEvent::AttemptFailed { .. }
        | RuntimeEvent::AttemptTimedOut { .. }
        | RuntimeEvent::AttemptLimitExceeded { .. }
        | RuntimeEvent::ToolExecutionStarted { .. }
        | RuntimeEvent::ToolExecutionCompleted { .. }
        | RuntimeEvent::ToolExecutionFailed { .. }
        | RuntimeEvent::CompactionStarted { .. }
        | RuntimeEvent::CompactionCompleted { .. } => true,
        _ => false,
    }
}

fn inherited(connection: &Connection) -> Result<StatisticsLayout, StoreError> {
    let mut state = StatisticsLayout::default();
    let mut activity = ActivityFold::default();
    let mut ttft_requests = 0;
    let parent = super::forks::history(connection)?;
    let local;
    let turns = if let Some(parent) = &parent {
        parent.turns.as_slice()
    } else {
        local = super::provenance::turns(connection)?;
        &local
    };
    for turn in turns {
        add_count(&mut state.statistics.turns, 1)?;
        if let Some(execution) = &turn.execution {
            add_count(&mut state.statistics.steps, execution.steps)?;
            add_count(
                &mut state.statistics.model_requests,
                execution.model_requests,
            )?;
            add_count(
                &mut state.statistics.requests_with_usage,
                execution.requests_with_usage,
            )?;
            add_count(
                &mut state.statistics.completed_responses,
                u64::from(execution.completed_response),
            )?;
            if let Some(usage) = &execution.reported_usage {
                add_usage(&mut state.statistics.reported_usage, usage);
            }
            add_count(&mut ttft_requests, execution.ttft_requests)?;
            activity.absorb(execution);
        }
    }
    state.statistics.timing = activity.summary();
    activity.record(&mut state.activity);
    Ok(state)
}
fn is_trace_anchor(event: &RuntimeEvent) -> bool {
    if let RuntimeEvent::ModelRequestStarted { owner, .. } = event
        && !matches!(
            owner,
            rustx_model::snapshot::ModelRequestOwner::Agent { .. }
        )
    {
        return false;
    }
    crate::trace::TraceFactKind::parse(super::observation_event::native_kind(event))
        .is_some_and(crate::trace::TraceFactKind::is_anchor)
}
#[derive(Default)]
struct NativeFacts {
    completed_response: bool,
    tool_span: Option<u64>,
}
fn completes_response(event: &RuntimeEvent) -> bool {
    use rustx_transcript::model::finish::ModelFinishReason::{Refusal, Stop};
    matches!(
        event,
        RuntimeEvent::AttemptCompleted {
            finish_reason: Stop | Refusal,
            ..
        }
    )
}

impl NativeFacts {
    fn read(
        connection: &Connection,
        event: &RuntimeEventEnvelope,
        attempt: &rustx_identity::AttemptId,
    ) -> Result<Self, StoreError> {
        let mut facts = Self::default();
        match &event.event {
            outcome if completes_response(outcome) => {
                facts.completed_response = connection
                    .prepare_cached(concat!(
                        "SELECT EXISTS(SELECT 1 FROM entries INDEXED BY entries_attempt_seq WHERE conversation_id=rustx_conversation_row() AND attempt_num=rustx_attempt_num(?1) AND wire_sequence<?2 AND kind_code=", journal_key!(assistant_message_committed), ")
                         OR EXISTS(SELECT 1 FROM event_refs WHERE conversation_id=rustx_conversation_row() AND scope_kind=16 AND ref_key=?1 AND wire_sequence<?2 AND kind_code=", journal_key!(assistant_message_committed), ")"
                    ))
                    .and_then(|mut statement| statement.query_row(params![attempt.as_str(),event.sequence],|row|row.get(0)))
                    .map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
            }
            RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. }
            | RuntimeEvent::ToolExecutionFailed { tool_call_id, .. } => {
                facts.tool_span = tool_settlement(connection, event, attempt, tool_call_id)?;
            }
            _ => {}
        }
        Ok(facts)
    }
}
fn elapsed_ms(start: chrono::DateTime<chrono::Utc>, end: chrono::DateTime<chrono::Utc>) -> u64 {
    u64::try_from(end.signed_duration_since(start).num_milliseconds()).unwrap_or(0)
}

fn settle_duration(local: &mut LocalStatisticsLayout, at: chrono::DateTime<chrono::Utc>) {
    if let Some(active) = local.view.duration.active.take() {
        let duration = elapsed_ms(active.started_at, at);
        local.view.duration.settled_ms = local.view.duration.settled_ms.saturating_add(duration);
    }
}

fn tool_settlement(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    attempt: &rustx_identity::AttemptId,
    tool_call_id: &rustx_identity::ToolCallId,
) -> Result<Option<u64>, StoreError> {
    let mut predecessor = None;
    for kind in [
        "tool_execution_started",
        "tool_execution_completed",
        "tool_execution_failed",
    ] {
        let fact:Option<(u64,String)>=connection.prepare_cached("SELECT r.wire_sequence,e.event_timestamp FROM tool_call_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.call_id=?1 AND r.attempt_key=rustx_attempt_key_text(?2) AND r.kind_code=?3 AND r.wire_sequence<?4 ORDER BY r.wire_sequence DESC LIMIT 1").and_then(|mut statement| statement.query_row(params![tool_call_id.as_str(),attempt.as_str(),super::event_kind_key::parameter(kind),event.sequence],|row|Ok((row.get(0)?,row.get(1)?)))).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        if let Some((sequence, timestamp)) = fact
            && predecessor
                .as_ref()
                .is_none_or(|(previous, _, _): &(u64, &str, String)| *previous < sequence)
        {
            predecessor = Some((sequence, kind, timestamp));
        }
    }
    if let Some((_, "tool_execution_started", timestamp)) = predecessor {
        let timestamp = chrono::DateTime::parse_from_rfc3339(&timestamp)
            .map_err(|error| storage(error.to_string()))?
            .with_timezone(&chrono::Utc);
        return Ok(Some(elapsed_ms(timestamp, event.timestamp)));
    }

    Ok(None)
}
/// Read the running count at the last anchor visible through this Journal cut.
pub fn trace_total(connection: &Connection, through: u64) -> Result<u64, StoreError> {
    connection
        .query_row_cached(
            "SELECT trace_anchor_total FROM entries INDEXED BY entries_trace_anchors
             WHERE conversation_id=rustx_conversation_row() AND trace_anchor_total IS NOT NULL AND wire_sequence<=?1
             ORDER BY wire_sequence DESC LIMIT 1",
            [through],
            |row| row.get(0),
        )
        .optional()
        .map(Option::unwrap_or_default)
        .map_err(|error| super::sqlite_error(&error, error.to_string()))
}

/// The caller writes the new total on the anchor in the same transaction.
/// Tool executions already owned by a tool request add no anchor.
pub fn next_trace_total(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    previous: u64,
) -> Result<(u64, Option<u64>), StoreError> {
    if !is_trace_anchor(&event.event)
        || (matches!(event.event, RuntimeEvent::ToolExecutionStarted { .. })
            && super::observation_trace::tool_request_owner(connection, event)?.is_some())
    {
        return Ok((previous, None));
    }
    let total = previous
        .checked_add(1)
        .ok_or_else(|| storage("native trace count exhausted"))?;
    Ok((total, Some(total)))
}

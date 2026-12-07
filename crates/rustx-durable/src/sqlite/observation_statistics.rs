//! Fold statistics on the entries that contribute to them.
use super::{Connection, ConversationStoreError, OptionalExtension, params, storage};
use crate::observation::statistics::{ConversationStatistics, ConversationTurnClock};
use crate::reading::TurnExecution;
use crate::response::{add_usage, timing::ActivityFold};
use crate::sqlite::statements::FixedStatements;
use rustx_types::events::types::{RuntimeEvent, RuntimeEventEnvelope};
mod contribution;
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
fn add_count(total: &mut u64, part: u64) -> Result<(), ConversationStoreError> {
    *total = total
        .checked_add(part)
        .ok_or_else(|| storage("native statistics count exceeds representation"))?;
    Ok(())
}
// A checkpoint occupies an ordinary Journal row. The existing wire index
// locates the exact checkpoint, and at most one interval is replayed.
pub(super) const CHECKPOINT_INTERVAL: u64 = 64;
pub(super) const STATISTICS_AT_CUT_SQL: &str = "SELECT record->'$.statistics',event_json,event_json_digest FROM conversation_entries WHERE wire_sequence=?1";
pub(super) const STATISTICS_TAIL_SQL: &str = "SELECT wire_sequence,event_json,event_json_digest
    FROM conversation_entries WHERE wire_sequence>?1 AND wire_sequence<=?2 AND attempt_id IS NOT NULL AND event_kind IN (
        'attempt_started','turn_started','assistant_message_committed','attempt_completed',
        'attempt_cancelled','attempt_failed','attempt_timed_out','attempt_limit_exceeded',
        'tool_execution_completed','tool_execution_failed','compaction_started','compaction_completed',
        'tool_execution_started','model_request_started','model_request_completed','model_request_failed') ORDER BY wire_sequence";

fn check_digest(json: &str, digest: &[u8]) -> Result<(), ConversationStoreError> {
    if digest != super::observation_event::event_digest(json) {
        return Err(storage("statistics event differs from Journal fact"));
    }
    Ok(())
}

fn layout(
    connection: &Connection,
    through: u64,
) -> Result<StatisticsLayout, ConversationStoreError> {
    let checkpoint = through - through % CHECKPOINT_INTERVAL;
    let row_error = |error: rusqlite::Error| super::sqlite_error(&error, error.to_string());
    let mut state = if checkpoint == 0 {
        inherited(connection)?
    } else {
        let (record, json, digest): (String, String, Vec<u8>) = connection
            .query_row_cached(STATISTICS_AT_CUT_SQL, [checkpoint], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(row_error)?;
        check_digest(&json, &digest)?;
        super::decode(&record, "statistics checkpoint")?
    };
    if checkpoint < through {
        let mut statement = connection
            .prepare_cached(STATISTICS_TAIL_SQL)
            .map_err(row_error)?;
        let mut rows = statement.query([checkpoint, through]).map_err(row_error)?;
        while let Some(row) = rows.next().map_err(row_error)? {
            let sequence: u64 = row.get(0).map_err(row_error)?;
            let json: String = row.get(1).map_err(row_error)?;
            let digest: Vec<u8> = row.get(2).map_err(row_error)?;
            check_digest(&json, &digest)?;
            let event: RuntimeEventEnvelope = super::decode(&json, "statistics event")?;
            if event.sequence != sequence {
                return Err(storage("statistics event disagrees with Journal position"));
            }
            apply(connection, &mut state, &event)?;
        }
    }
    Ok(state)
}

fn apply(
    connection: &Connection,
    state: &mut StatisticsLayout,
    event: &RuntimeEventEnvelope,
) -> Result<(), ConversationStoreError> {
    if requires_statistics(event)
        && let Some(attempt) = event.attempt_id.as_ref()
    {
        contribution::Contribution::capture(connection, event, attempt, state)?.apply(state)?;
    }
    Ok(())
}

pub(super) fn checkpoint_record(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    record: Option<&str>,
) -> Result<Option<String>, ConversationStoreError> {
    if !event.sequence.is_multiple_of(CHECKPOINT_INTERVAL) {
        return Ok(None);
    }
    let mut state = layout(connection, event.sequence - 1)?;
    apply(connection, &mut state, event)?;
    let mut record: serde_json::Map<String, serde_json::Value> = record
        .map(|record| super::decode(record, "entry record"))
        .transpose()?
        .unwrap_or_default();
    let checkpoint = serde_json::to_value(state).map_err(|error| storage(error.to_string()))?;
    record.insert("statistics".into(), checkpoint);
    crate::records::encode(&record, "entry record").map(Some)
}
fn at_cut(
    connection: &Connection,
    through: u64,
) -> Result<StatisticsLayout, ConversationStoreError> {
    let actual: u64 = connection
        .prepare_cached("SELECT (record->>'$.event_seq') FROM conversations WHERE rowid=rustx_conversation_row()")
        .and_then(|mut statement| statement.query_row([], |row| row.get(0)))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    if through > actual {
        return Err(ConversationStoreError::InvalidReference(
            "future native statistics cut".into(),
        ));
    }
    layout(connection, through)
}
pub fn read(
    connection: &Connection,
    through: u64,
) -> Result<ConversationStatistics, ConversationStoreError> {
    Ok(at_cut(connection, through)?.statistics)
}
/// The native head and the supplied Journal boundary were already checked in
/// this transaction. Verify the selected self-contained full record.
pub fn read_validated(
    validated: &super::observation::ValidatedCut<'_, '_>,
) -> Result<ConversationStatistics, ConversationStoreError> {
    Ok(layout(validated.connection()?, validated.expected().read.journal)?.statistics)
}
pub fn agent_read(
    connection: &Connection,
    through: u64,
) -> Result<crate::observation::statistics::AgentStatistics, ConversationStoreError> {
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
            crate::model::snapshot::ModelRequestOwner::Agent { .. }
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

fn inherited(connection: &Connection) -> Result<StatisticsLayout, ConversationStoreError> {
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
            crate::model::snapshot::ModelRequestOwner::Agent { .. }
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
impl NativeFacts {
    fn read(
        connection: &Connection,
        event: &RuntimeEventEnvelope,
        attempt: &rustx_types::runtime::identity::AttemptId,
    ) -> Result<Self, ConversationStoreError> {
        let mut facts = Self::default();
        match &event.event {
            RuntimeEvent::AttemptCompleted {
                finish_reason:
                    rustx_types::model::finish::ModelFinishReason::Stop
                    | rustx_types::model::finish::ModelFinishReason::Refusal,
                ..
            } => {
                facts.completed_response = connection
                    .prepare_cached(concat!("SELECT EXISTS(SELECT 1 FROM entries INDEXED BY entries_journal_attempt_kind_idx WHERE conversation_id=rustx_conversation_row() AND attempt_key = ", crate::sqlite::event_owner_key::attempt_parameter!("?1"), " AND event_kind_key=x'0006' AND wire_sequence<?2)"))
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
fn settle_duration(local: &mut LocalStatisticsLayout, at: chrono::DateTime<chrono::Utc>) {
    if let Some(active) = local.view.duration.active.take() {
        let duration = u64::try_from(
            at.signed_duration_since(active.started_at)
                .num_milliseconds(),
        )
        .unwrap_or(0);
        local.view.duration.settled_ms = local.view.duration.settled_ms.saturating_add(duration);
    }
}

fn tool_settlement(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    attempt: &rustx_types::runtime::identity::AttemptId,
    tool_call_id: &rustx_types::runtime::identity::ToolCallId,
) -> Result<Option<u64>, ConversationStoreError> {
    // One exact indexed native lifecycle predecessor; no active Tool mirror.
    let mut predecessor = None;
    for kind in [
        "tool_execution_started",
        "tool_execution_completed",
        "tool_execution_failed",
    ] {
        let fact:Option<(u64,String)>=connection.prepare_cached(concat!("SELECT wire_sequence,event_timestamp FROM entries INDEXED BY entries_journal_observation_tool_idx WHERE conversation_id=rustx_conversation_row() AND event_tool_call_id=?1 AND attempt_key = ", crate::sqlite::event_owner_key::attempt_parameter!("?2"), " AND event_kind_key=?3 AND wire_sequence<?4 ORDER BY wire_sequence DESC LIMIT 1")).and_then(|mut statement| statement.query_row(params![tool_call_id.as_str(),attempt.as_str(),super::event_kind_key::parameter(kind),event.sequence],|row|Ok((row.get(0)?,row.get(1)?)))).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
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
        let span = u64::try_from(
            event
                .timestamp
                .signed_duration_since(timestamp)
                .num_milliseconds(),
        )
        .unwrap_or(0);
        return Ok(Some(span));
    }

    Ok(None)
}
/// Read the running count at the last anchor visible through this Journal cut.
pub fn trace_total(connection: &Connection, through: u64) -> Result<u64, ConversationStoreError> {
    connection
        .query_row_cached(
            "SELECT trace_anchor_total FROM conversation_entries WHERE trace_anchor_total IS NOT NULL
             AND wire_sequence<=?1 ORDER BY wire_sequence DESC LIMIT 1",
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
) -> Result<(u64, Option<u64>), ConversationStoreError> {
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

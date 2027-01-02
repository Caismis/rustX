//! Attempt execution summaries folded from native Journal facts.
use crate::sqlite::statements::FixedStatements;
use super::{Connection, OptionalExtension, StoreError, params, storage};
use crate::observation::{
    AttemptExecutionSummary, AttemptModelName, AttemptModelNamePage, HEADER_PAGE_MAX,
    ObservationValueChunk,
};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{AttemptId, RequestId};
use serde::Serialize;
#[derive(Default)]
pub(super) struct ExecutionLayout {
    models: std::collections::HashSet<String>,
    pub(super) summary: AttemptExecutionSummary,
    timing: crate::response::timing::TimingFold,
    closing: Option<rustx_identity::MessageId>,
}
pub(super) const RESPONSE_KINDS: &[&str] = &[
    "attempt_started",
    "assistant_message_committed",
    "attempt_completed",
    "attempt_cancelled",
    "attempt_failed",
    "attempt_timed_out",
    "attempt_limit_exceeded",
    "model_request_started",
    "model_request_completed",
    "model_request_failed",
];
pub(super) static EXECUTION_FACTS: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| super::reading::attempt_facts::ordered(RESPONSE_KINDS));

pub(super) fn scan(
    connection: &Connection,
    statement: &str,
    attempt: &AttemptId,
    through: u64,
    mut visit: impl FnMut(&RuntimeEventEnvelope, &rusqlite::Row<'_>) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    let mut conv_key: Option<String> = None;
    let mut statement = connection
        .prepare_cached(statement)
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    let col_count = statement.column_count();
    let mut rows = statement
        .query(params![attempt.as_str(), through])
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    while let Some(row) = rows
        .next()
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?
    {
        let key = match conv_key.as_deref() {
            Some(key) => key,
            None => conv_key.insert(if col_count == 13 {
                row.get(12)
                    .map_err(|error| super::sqlite_error(&error, error.to_string()))?
            } else {
                connection
                    .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
                    .map_err(|error| super::sqlite_error(&error, error.to_string()))?
            }),
        };
        let event = super::event_envelope::decode_row(row, 0, key)?;
        if event.attempt_id.as_ref() != Some(attempt) {
            return Err(storage(
                "execution fact disagrees with native Journal owner",
            ));
        }
        visit(&event, row)?;
    }
    Ok(())
}

fn layout(
    connection: &Connection,
    attempt: &AttemptId,
    through: u64,
) -> Result<ExecutionLayout, StoreError> {
    let mut state = ExecutionLayout::default();
    scan(
        connection,
        &EXECUTION_FACTS,
        attempt,
        through,
        |event, _| fold(event, &mut state),
    )?;
    if let Some(message) = state.closing.take() {
        state.summary.closing_ledger_position = connection
            .prepare_cached("SELECT message_ordinal FROM conversation_entries WHERE message_id=?1")
            .and_then(|mut statement| statement.query_row([message.as_str()], |row| row.get(0)))
            .optional()
            .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
        state.summary.closing_message_id = (message.as_str().len() <= 256).then_some(message);
    }
    Ok(state)
}

pub fn summary_at_sequence(
    connection: &Connection,
    sequence: u64,
) -> Result<Option<AttemptExecutionSummary>, StoreError> {
    let Some(event) = super::journal::find_event_at_sequence(connection, sequence)? else {
        return Ok(None);
    };
    if !required(&event) {
        return Ok(None);
    }
    let attempt = event
        .attempt_id
        .as_ref()
        .expect("execution fact has an attempt");
    summary(connection, attempt, sequence).map(Some)
}

pub fn summary(
    connection: &Connection,
    attempt: &AttemptId,
    through: u64,
) -> Result<AttemptExecutionSummary, StoreError> {
    Ok(finish(layout(connection, attempt, through)?))
}

#[must_use]
pub fn required(event: &RuntimeEventEnvelope) -> bool {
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
        | RuntimeEvent::AssistantMessageCommitted { .. }
        | RuntimeEvent::AttemptCompleted { .. }
        | RuntimeEvent::AttemptCancelled { .. }
        | RuntimeEvent::AttemptFailed { .. }
        | RuntimeEvent::AttemptTimedOut { .. }
        | RuntimeEvent::AttemptLimitExceeded { .. } => true,
        _ => false,
    }
}
pub fn summary_selected(
    connection: &Connection,
    sequence: u64,
    through: u64,
) -> Result<AttemptExecutionSummary, StoreError> {
    let attempt = selected_attempt(connection, sequence, through)?;
    Ok(finish(layout(connection, &attempt, through)?))
}

pub fn failure_bytes(error: &rustx_events::types::AttemptFailure) -> Result<u64, StoreError> {
    Ok(super::content::structural_json(&BorrowedFailure(error))?.len() as u64)
}

pub(super) fn fold(
    event: &RuntimeEventEnvelope,
    state: &mut ExecutionLayout,
) -> Result<(), StoreError> {
    if !required(event) {
        return Ok(());
    }
    match &event.event {
        RuntimeEvent::AttemptStarted { .. } => {
            state.summary.started_at = Some(event.timestamp);
        }
        RuntimeEvent::ModelRequestStarted {
            request_id, model, ..
        } => {
            request_started(
                event,
                request_id,
                model,
                state.models.insert(model.clone()),
                state,
            )?;
        }
        RuntimeEvent::ModelRequestCompleted {
            request_id,
            usage,
            generation,
            ..
        }
        | RuntimeEvent::ModelRequestFailed {
            request_id,
            usage,
            generation,
            ..
        } => {
            state
                .timing
                .terminal(request_id, *generation, usage.as_ref());
            if let Some(usage) = usage {
                state.summary.reports += 1;
                crate::response::add_usage(&mut state.summary.usage, usage);
            }
        }
        RuntimeEvent::AssistantMessageCommitted {
            message_id,
            aborted: false,
        } => {
            state.closing = Some(message_id.clone());
            state.summary.closing_identity_sequence = Some(event.sequence);
        }
        RuntimeEvent::AttemptCompleted { finish_reason, .. } => {
            let (reason, deferred) = finite_finish_reason(finish_reason);
            state.summary.finish_reason = Some(reason);
            state.summary.finish_reason_deferred = deferred;
            state.summary.finish_reason_sequence = Some(event.sequence);
            close(&mut state.summary, event, "attempt_completed");
        }
        RuntimeEvent::AttemptCancelled { .. } => {
            close(&mut state.summary, event, "attempt_cancelled");
        }
        RuntimeEvent::AttemptFailed { error, .. } => {
            attempt_failed(event, error, &mut state.summary)?;
        }
        RuntimeEvent::AttemptTimedOut { .. } => {
            close(&mut state.summary, event, "attempt_timed_out");
        }
        RuntimeEvent::AttemptLimitExceeded { .. } => {
            close(&mut state.summary, event, "attempt_limit_exceeded");
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn finish_response(
    mut state: ExecutionLayout,
    members: &crate::observation::AttemptMemberCounts,
) -> AttemptExecutionSummary {
    if let Some(rustx_observation::content::CanonicalContentLocator::ByLedgerPosition {
        position,
    }) = &members.final_message_locator
    {
        state.summary.closing_ledger_position = Some(*position);
        state
            .summary
            .closing_message_id
            .clone_from(&members.final_message_id);
    }
    finish(state)
}

pub(super) fn model_offset(summary: &AttemptExecutionSummary) -> Option<u64> {
    let len = summary.models.len() as u64;
    (len < summary.models_total).then_some(len)
}

fn finish(mut state: ExecutionLayout) -> AttemptExecutionSummary {
    state.summary.models_next_offset = model_offset(&state.summary);
    if let Some(end) = state.summary.ended_at {
        state.summary.timing = state.timing.summary(state.summary.started_at, end);
    }
    state.summary
}
fn attempt_failed(
    event: &RuntimeEventEnvelope,
    error: &rustx_events::types::AttemptFailure,
    summary: &mut AttemptExecutionSummary,
) -> Result<(), StoreError> {
    summary.failure_readable_end = failure_bytes(error)?;
    let (failure, deferred) = crate::observation::failure::finite_attempt_failure(error);
    summary.failure = Some(failure);
    summary.failure_deferred = deferred;
    close(summary, event, "attempt_failed");
    Ok(())
}
fn request_started(
    event: &RuntimeEventEnvelope,
    request_id: &RequestId,
    model: &str,
    first_use: bool,
    state: &mut ExecutionLayout,
) -> Result<(), StoreError> {
    state.summary.requests = state
        .summary
        .requests
        .checked_add(1)
        .ok_or_else(|| storage("request count exhausted"))?;
    state.timing.start(request_id.clone());
    state.summary.last_request_sequence = Some(event.sequence);
    state.summary.last_request_id = (request_id.as_str().len() <= 512).then(|| request_id.clone());
    state.summary.last_request_id_source = state.summary.last_request_id.is_none().then(|| {
        request_source(
            event.sequence,
            super::observation_request_summary::serialized_bytes(&request_id.as_str())
                .expect("borrowed string encodes"),
        )
    });
    if first_use {
        let ordinal = state.summary.models_total;
        state.summary.models_total += 1;
        if ordinal == state.summary.models.len() as u64
            && ordinal < HEADER_PAGE_MAX as u64
            && super::observation_request_summary::serialized_bytes(&model)? <= 1024
        {
            state.summary.models.push(model.to_owned());
            if rustx_observation::bounded::bounded_bytes(&state.summary, 12_288).is_none() {
                state.summary.models.pop();
            }
        }
    }
    Ok(())
}
fn close(summary: &mut AttemptExecutionSummary, event: &RuntimeEventEnvelope, kind: &str) {
    summary.ended_at = Some(event.timestamp);
    summary.terminal_event_id =
        (event.event_id.as_str().len() <= 256).then(|| event.event_id.clone());
    summary.terminal_sequence = Some(event.sequence);
    summary.terminal_kind = Some(kind.into());
}
const MODEL_SOURCES_CANONICAL: &str = concat!(
    "SELECT first.wire_sequence,first.event_json->>'$.request_id',first.event_json->>'$.model' FROM (
         SELECT min(wire_sequence) AS wire_sequence FROM entries INDEXED BY entries_attempt_seq
           WHERE conversation_id=rustx_conversation_row() AND attempt_num=?1
             AND kind_code=", journal_key!(model_request_started), " AND event_json->>'$.owner.type'='agent' AND wire_sequence<=?2
           GROUP BY event_json->>'$.model'
           ORDER BY min(wire_sequence) LIMIT ?3 OFFSET ?4
     ) AS models JOIN entries first INDEXED BY entries_wire ON first.conversation_id=rustx_conversation_row() AND first.wire_sequence=models.wire_sequence ORDER BY first.wire_sequence",
);

const MODEL_SOURCES_RAW: &str = concat!(
    "SELECT first.wire_sequence,first.event_json->>'$.request_id',first.event_json->>'$.model' FROM (
         SELECT min(r.wire_sequence) AS wire_sequence FROM event_refs r
           CROSS JOIN entries e INDEXED BY entries_wire
             ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence
           WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=16 AND r.ref_key=?1
             AND r.kind_code=", journal_key!(model_request_started), " AND e.event_json->>'$.owner.type'='agent' AND r.wire_sequence<=?2
           GROUP BY e.event_json->>'$.model'
           ORDER BY min(r.wire_sequence) LIMIT ?3 OFFSET ?4
     ) AS models JOIN entries first INDEXED BY entries_wire ON first.conversation_id=rustx_conversation_row() AND first.wire_sequence=models.wire_sequence ORDER BY first.wire_sequence",
);

fn model_sources(
    connection: &Connection,
    attempt: &AttemptId,
    through: u64,
    offset: u64,
    limit: usize,
) -> Result<Vec<(u64, String, String)>, StoreError> {
    let conv_key: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    let sources = if let (Some(attempt_num), None) =
        super::event_envelope::parse_attempt_key(conv_key.as_str(), Some(attempt))
    {
        let mut statement = connection
            .prepare_cached(MODEL_SOURCES_CANONICAL)
            .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
        statement
            .query_map(params![attempt_num, through, limit, offset], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(|error| super::sqlite_error(&error, error.to_string()))?
            .collect::<Result<_, _>>()
            .map_err(|error| super::sqlite_error(&error, error.to_string()))?
    } else {
        let mut statement = connection
            .prepare_cached(MODEL_SOURCES_RAW)
            .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
        statement
            .query_map(params![attempt.as_str(), through, limit, offset], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(|error| super::sqlite_error(&error, error.to_string()))?
            .collect::<Result<_, _>>()
            .map_err(|error| super::sqlite_error(&error, error.to_string()))?
    };
    Ok(sources)
}

pub fn models(
    connection: &Connection,
    attempt: &AttemptId,
    through: u64,
    offset: u64,
    limit: usize,
) -> Result<AttemptModelNamePage, StoreError> {
    if limit == 0 || limit > HEADER_PAGE_MAX {
        return Err(StoreError::InvalidContentRange);
    }
    let total = layout(connection, attempt, through)?.summary.models_total;
    if offset > total {
        return Err(StoreError::InvalidContentRange);
    }
    let mut names = Vec::with_capacity(limit);
    for ((source_sequence, request, model), ordinal) in
        model_sources(connection, attempt, through, offset, limit)?
            .into_iter()
            .zip(offset..)
    {
        let encoded_bytes = super::observation_request_summary::serialized_bytes(&model)?;
        let (request_id, request_id_source) = if request.len() <= 512 {
            (Some(RequestId::new(request)), None)
        } else {
            let bytes = super::observation_request_summary::serialized_bytes(&request)?;
            (None, Some(request_source(source_sequence, bytes)))
        };
        names.push(AttemptModelName {
            ordinal,
            source_sequence,
            request_id,
            request_id_source,
            encoded_bytes,
            value: (encoded_bytes <= 1024).then_some(model),
        });
    }
    let next = offset + names.len() as u64;
    if next != total.min(offset + limit as u64) {
        return Err(storage(
            "native model name history differs from execution summary",
        ));
    }
    Ok(AttemptModelNamePage {
        total,
        offset,
        names,
        next_offset: (next < total).then_some(next),
    })
}

pub fn model_value(
    connection: &Connection,
    attempt: &AttemptId,
    through: u64,
    ordinal: u64,
    offset: u64,
    max_bytes: u32,
) -> Result<ObservationValueChunk, StoreError> {
    let total = layout(connection, attempt, through)?.summary.models_total;
    if ordinal >= total {
        return Err(StoreError::InvalidReference(
            "model name source unavailable".into(),
        ));
    }
    let (_, _, model) = model_sources(connection, attempt, through, ordinal, 1)?
        .pop()
        .ok_or_else(|| storage("native model name unavailable"))?;
    super::content::value_chunk(&super::content::canonical_json(&model)?, offset, max_bytes)
}

fn selected_attempt(
    connection: &Connection,
    sequence: u64,
    through: u64,
) -> Result<AttemptId, StoreError> {
    if sequence == 0 || sequence > through {
        return Err(StoreError::InvalidReference(
            "execution fact outside cut".into(),
        ));
    }
    super::journal::find_event_at_sequence(connection, sequence)?
        .filter(required)
        .and_then(|event| event.attempt_id)
        .ok_or_else(|| storage("native execution attempt unavailable"))
}

pub fn models_at(
    connection: &Connection,
    sequence: u64,
    through: u64,
    offset: u64,
    limit: usize,
) -> Result<AttemptModelNamePage, StoreError> {
    let attempt = selected_attempt(connection, sequence, through)?;
    models(connection, &attempt, through, offset, limit)
}

pub fn model_value_at(
    connection: &Connection,
    sequence: u64,
    through: u64,
    ordinal: u64,
    offset: u64,
    max_bytes: u32,
) -> Result<ObservationValueChunk, StoreError> {
    let attempt = selected_attempt(connection, sequence, through)?;
    model_value(connection, &attempt, through, ordinal, offset, max_bytes)
}

fn attempt_failure_range(
    connection: &Connection,
    sequence: u64,
    offset: u64,
    end: u64,
    max_bytes: u32,
) -> Result<ObservationValueChunk, StoreError> {
    let Some(event) = super::journal::find_event_at_sequence(connection, sequence)? else {
        return Err(storage("native failure unavailable"));
    };
    let RuntimeEvent::AttemptFailed { error, .. } = event.event else {
        return Err(storage("native failure unavailable"));
    };
    let bytes = super::content::structural_json(&BorrowedFailure(&error))?;
    let chunk = super::content::value_chunk(&bytes, offset, max_bytes)?;
    if chunk.end_offset != end {
        return Err(storage("native failure length changed"));
    }
    Ok(chunk)
}

struct BorrowedFailure<'a>(&'a rustx_events::types::AttemptFailure);
impl schemars::JsonSchema for BorrowedFailure<'_> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ViewAttemptFailure".into()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        <crate::observation::failure::ViewAttemptFailure as schemars::JsonSchema>::json_schema(
            generator,
        )
    }
}
impl Serialize for BorrowedFailure<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        match self.0 {
            rustx_events::types::AttemptFailure::Model { error } => {
                let mut value = serializer.serialize_struct("ViewAttemptFailure", 4)?;
                value.serialize_field("type", "model")?;
                value.serialize_field("kind", &error.kind)?;
                value.serialize_field("message", &error.message)?;
                value.serialize_field("retry_after_ms", &error.retry_after_ms)?;
                value.end()
            }
            rustx_events::types::AttemptFailure::Runtime { error } => {
                let mut value = serializer.serialize_struct("ViewAttemptFailure", 2)?;
                value.serialize_field("type", "runtime")?;
                value.serialize_field("error", error)?;
                value.end()
            }
        }
    }
}
fn request_source(sequence: u64, encoded_bytes: u64) -> crate::observation::tool::JournalFieldRef {
    crate::observation::tool::JournalFieldRef {
        sequence,
        path: vec!["event".into(), "request_id".into()],
        encoded_bytes,
    }
}
pub fn failure_value(
    connection: &Connection,
    attempt: &AttemptId,
    through: u64,
    offset: u64,
    max_bytes: u32,
) -> Result<ObservationValueChunk, StoreError> {
    if max_bytes == 0
        || max_bytes > 65_536
        || offset > rustx_observation::content::CONTENT_SAFE_INTEGER_MAX
    {
        return Err(StoreError::InvalidContentRange);
    }
    let summary = summary(connection, attempt, through)?;
    let event = summary
        .terminal_sequence
        .filter(|_| summary.failure.is_some())
        .ok_or_else(|| {
            StoreError::InvalidReference("failure diagnostic source unavailable".into())
        })?;
    if offset > summary.failure_readable_end {
        return Err(StoreError::InvalidContentRange);
    }
    let end = offset
        .checked_add(u64::from(max_bytes))
        .ok_or(StoreError::InvalidContentRange)?
        .min(summary.failure_readable_end);
    attempt_failure_range(connection, event, offset, end, max_bytes)
}

pub fn failure_at(
    connection: &Connection,
    sequence: u64,
    offset: u64,
    max_bytes: u32,
) -> Result<ObservationValueChunk, StoreError> {
    if max_bytes == 0
        || max_bytes > 65_536
        || offset > rustx_observation::content::CONTENT_SAFE_INTEGER_MAX
    {
        return Err(StoreError::InvalidContentRange);
    }
    let summary = summary_at_sequence(connection, sequence)?
        .ok_or_else(|| storage("native execution fact unavailable"))?;
    let event = summary
        .terminal_sequence
        .filter(|_| summary.failure.is_some())
        .ok_or_else(|| {
            StoreError::InvalidReference("failure diagnostic source unavailable".into())
        })?;
    if offset > summary.failure_readable_end {
        return Err(StoreError::InvalidContentRange);
    }
    let end = offset
        .checked_add(u64::from(max_bytes))
        .ok_or(StoreError::InvalidContentRange)?
        .min(summary.failure_readable_end);
    attempt_failure_range(connection, event, offset, end, max_bytes)
}

#[must_use]
pub fn finite_finish_reason(
    reason: &rustx_transcript::model::finish::ModelFinishReason,
) -> (rustx_transcript::model::finish::ModelFinishReason, bool) {
    if let rustx_transcript::model::finish::ModelFinishReason::Other { reason } = reason {
        let mut end = reason.len().min(256);
        while !reason.is_char_boundary(end) {
            end -= 1;
        }
        (
            rustx_transcript::model::finish::ModelFinishReason::Other {
                reason: reason[..end].into(),
            },
            end < reason.len(),
        )
    } else {
        (reason.clone(), false)
    }
}

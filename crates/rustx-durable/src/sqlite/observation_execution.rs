//! Attempt execution summaries folded from native Journal facts.
use super::{Connection, ConversationStoreError, OptionalExtension, params, storage};
use crate::observation::{
    AttemptExecutionSummary, AttemptModelName, AttemptModelNamePage, HEADER_PAGE_MAX,
    ObservationValueChunk,
};
use rustx_types::events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_types::runtime::identity::{AttemptId, RequestId};
use serde::Serialize;
pub struct Captured {
    pub value: AttemptExecutionSummary,
}
#[derive(Default)]
struct ExecutionLayout {
    first_sequence: u64,
    latest_sequence: u64,
    summary: AttemptExecutionSummary,
    first_request_sequence: Option<u64>,
    first_ttft: Option<u64>,
    terminals: u64,
    duration_invalid: bool,
    output_invalid: bool,
    observed_output: bool,
    generation_ms: u64,
    output_tokens: u64,
}
pub(super) static EXECUTION_FACTS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    super::reading::attempt_facts::ordered(&[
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
    ])
});

fn layout(
    connection: &Connection,
    attempt: &AttemptId,
    through: u64,
) -> Result<ExecutionLayout, ConversationStoreError> {
    let mut statement = connection
        .prepare_cached(&EXECUTION_FACTS)
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    let mut rows = statement
        .query(params![attempt.as_str(), through])
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    let mut state = ExecutionLayout::default();
    let mut models = std::collections::HashSet::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?
    {
        let sequence: u64 = row
            .get(1)
            .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
        let json: String = row
            .get(0)
            .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
        let event: RuntimeEventEnvelope = super::decode(&json, "execution fact")?;
        if event.sequence != sequence || event.attempt_id.as_ref() != Some(attempt) {
            return Err(storage(
                "execution fact disagrees with native Journal owner",
            ));
        }
        if required(&event) {
            fold(connection, &event, &mut state, &mut models)?;
        }
    }
    Ok(state)
}

pub fn summary_at_sequence(
    connection: &Connection,
    sequence: u64,
) -> Result<Option<AttemptExecutionSummary>, ConversationStoreError> {
    summary_at_sequence_prepared(connection, sequence, None)
}

pub fn summary_at_sequence_prepared(
    connection: &Connection,
    sequence: u64,
    prepared: Option<&Captured>,
) -> Result<Option<AttemptExecutionSummary>, ConversationStoreError> {
    if let Some(prepared) = prepared {
        return Ok(Some(prepared.value.clone()));
    }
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
) -> Result<AttemptExecutionSummary, ConversationStoreError> {
    Ok(finish(layout(connection, attempt, through)?))
}

pub fn summary_prepared(
    connection: &Connection,
    attempt: &AttemptId,
    through: u64,
    prepared: Option<&Captured>,
) -> Result<AttemptExecutionSummary, ConversationStoreError> {
    prepared.map_or_else(
        || summary(connection, attempt, through),
        |value| Ok(value.value.clone()),
    )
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
            crate::model::snapshot::ModelRequestOwner::Agent { .. }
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
) -> Result<AttemptExecutionSummary, ConversationStoreError> {
    summary_selected_with_proof(connection, sequence, through).map(|result| result.0)
}
pub fn summary_selected_with_proof(
    connection: &Connection,
    sequence: u64,
    through: u64,
) -> Result<(AttemptExecutionSummary, u64, u64), ConversationStoreError> {
    let attempt = selected_attempt(connection, sequence, through)?;
    let state = layout(connection, &attempt, through)?;
    let (first, latest) = (state.first_sequence, state.latest_sequence);
    Ok((finish(state), first, latest))
}

pub fn prepare_terminal(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
) -> Result<Option<Captured>, ConversationStoreError> {
    if !matches!(
        event.event,
        RuntimeEvent::AttemptCompleted { .. } | RuntimeEvent::AttemptFailed { .. }
    ) {
        return Ok(None);
    }
    let Some(attempt) = &event.attempt_id else {
        return Ok(None);
    };
    let mut state = layout(connection, attempt, event.sequence.saturating_sub(1))?;
    fold(
        connection,
        event,
        &mut state,
        &mut std::collections::HashSet::new(),
    )?;
    Ok(Some(Captured {
        value: finish(state),
    }))
}

fn fold(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    state: &mut ExecutionLayout,
    models: &mut std::collections::HashSet<String>,
) -> Result<(), ConversationStoreError> {
    if state.first_sequence == 0 {
        state.first_sequence = event.sequence;
    }
    state.latest_sequence = event.sequence;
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
                models.insert(model.clone()),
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
            request_settled(
                connection,
                event,
                request_id,
                usage.as_ref(),
                generation.as_ref(),
                state,
            )?;
        }
        RuntimeEvent::AssistantMessageCommitted {
            message_id,
            aborted: false,
        } => {
            state.summary.closing_message_id =
                (message_id.as_str().len() <= 256).then(|| message_id.clone());
            state.summary.closing_ledger_position = connection
                .prepare_cached(
                    "SELECT message_ordinal FROM conversation_entries WHERE message_id=?1",
                )
                .and_then(|mut statement| {
                    statement.query_row([message_id.as_str()], |row| row.get(0))
                })
                .optional()
                .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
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

fn finish(mut state: ExecutionLayout) -> AttemptExecutionSummary {
    state.summary.models_next_offset = ((state.summary.models.len() as u64)
        < state.summary.models_total)
        .then_some(state.summary.models.len() as u64);
    finish_timing(&mut state);
    state.summary
}
fn attempt_failed(
    event: &RuntimeEventEnvelope,
    error: &rustx_types::events::types::AttemptFailure,
    summary: &mut AttemptExecutionSummary,
) -> Result<(), ConversationStoreError> {
    summary.failure_readable_end =
        super::content::structural_json(&BorrowedFailure(error))?.len() as u64;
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
) -> Result<(), ConversationStoreError> {
    state.summary.requests = state
        .summary
        .requests
        .checked_add(1)
        .ok_or_else(|| storage("request count exhausted"))?;
    state.first_request_sequence.get_or_insert(event.sequence);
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
            if rustx_types::observation::bounded::bounded_bytes(&state.summary, 12_288).is_none() {
                state.summary.models.pop();
            }
        }
    }
    Ok(())
}
fn request_settled(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    request_id: &RequestId,
    usage: Option<&rustx_types::model::types::ModelUsage>,
    generation: Option<&rustx_types::model::generation_evidence::GenerationEvidence>,
    state: &mut ExecutionLayout,
) -> Result<(), ConversationStoreError> {
    state.terminals += 1;
    if let Some(usage) = usage {
        state.summary.reports += 1;
        crate::response::add_usage(&mut state.summary.usage, usage);
    }
    let start:Option<u64>=connection.prepare_cached("SELECT wire_sequence FROM entries INDEXED BY entries_journal_request_id_kind_idx WHERE conversation_id=rustx_conversation_row() AND event_request_id=?1 AND event_kind='model_request_started' AND wire_sequence<?2 ORDER BY wire_sequence DESC LIMIT 1").and_then(|mut statement| statement.query_row(params![request_id.as_str(),event.sequence],|row|row.get(0))).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    if state.first_request_sequence.is_some() && state.first_request_sequence == start {
        state.first_ttft = generation.and_then(
            rustx_types::model::generation_evidence::GenerationEvidence::time_to_first_output_ms,
        );
    }
    if let Some(generation) = generation {
        if generation.first_output_ms.is_some() {
            state.observed_output = true;
            if let Some(span) = generation.generation_ms() {
                state.generation_ms = state
                    .generation_ms
                    .checked_add(span)
                    .ok_or_else(|| storage("request timing exhausted"))?;
                match usage
                    .and_then(|usage| usage.output_tokens)
                    .filter(|_| span > 0)
                {
                    Some(output_tokens) => {
                        state.output_tokens = state
                            .output_tokens
                            .checked_add(output_tokens)
                            .ok_or_else(|| storage("output count exhausted"))?;
                    }
                    None => state.output_invalid = true,
                }
            } else {
                state.duration_invalid = true;
                state.output_invalid = true;
            }
        } else if generation.last_output_ms.is_some() {
            state.duration_invalid = true;
            state.output_invalid = true;
        } else if usage.and_then(|usage| usage.output_tokens) != Some(0) {
            state.output_invalid = true;
        }
    } else {
        state.duration_invalid = true;
        state.output_invalid = true;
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
const MODEL_SOURCES: &str = concat!(
    "SELECT first.wire_sequence,first.event_request_id,first.event_json->>'$.event.model' FROM (
         SELECT min(wire_sequence) AS wire_sequence FROM entries INDEXED BY entries_journal_attempt_kind_idx
           WHERE conversation_id=rustx_conversation_row() AND attempt_key=",
    super::event_owner_key::attempt_parameter!("?1"),
    " AND event_kind_key=x'0004' AND event_owner_kind='agent' AND wire_sequence<=?2
           GROUP BY event_json->>'$.event.model'
           ORDER BY min(wire_sequence) LIMIT ?3 OFFSET ?4
     ) AS models JOIN conversation_entries first ON first.wire_sequence=models.wire_sequence ORDER BY first.wire_sequence",
);

fn model_sources(
    connection: &Connection,
    attempt: &AttemptId,
    through: u64,
    offset: u64,
    limit: usize,
) -> Result<Vec<(u64, String, String)>, ConversationStoreError> {
    let mut statement = connection
        .prepare_cached(MODEL_SOURCES)
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    let sources = statement
        .query_map(params![attempt.as_str(), through, limit, offset], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    sources
        .collect::<Result<_, _>>()
        .map_err(|error| super::sqlite_error(&error, error.to_string()))
}

pub fn models(
    connection: &Connection,
    attempt: &AttemptId,
    through: u64,
    offset: u64,
    limit: usize,
) -> Result<AttemptModelNamePage, ConversationStoreError> {
    if limit == 0 || limit > HEADER_PAGE_MAX {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let total = layout(connection, attempt, through)?.summary.models_total;
    if offset > total {
        return Err(ConversationStoreError::InvalidContentRange);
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
) -> Result<ObservationValueChunk, ConversationStoreError> {
    let total = layout(connection, attempt, through)?.summary.models_total;
    if ordinal >= total {
        return Err(ConversationStoreError::InvalidReference(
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
) -> Result<AttemptId, ConversationStoreError> {
    if sequence == 0 || sequence > through {
        return Err(ConversationStoreError::InvalidReference(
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
) -> Result<AttemptModelNamePage, ConversationStoreError> {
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
) -> Result<ObservationValueChunk, ConversationStoreError> {
    let attempt = selected_attempt(connection, sequence, through)?;
    model_value(connection, &attempt, through, ordinal, offset, max_bytes)
}

fn attempt_failure_range(
    connection: &Connection,
    sequence: u64,
    offset: u64,
    end: u64,
    max_bytes: u32,
) -> Result<ObservationValueChunk, ConversationStoreError> {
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

struct BorrowedFailure<'a>(&'a rustx_types::events::types::AttemptFailure);
impl schemars::JsonSchema for BorrowedFailure<'_> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "RuntimeClientAttemptFailure".into()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        <crate::observation::failure::RuntimeClientAttemptFailure as schemars::JsonSchema>::json_schema(generator)
    }
}
impl Serialize for BorrowedFailure<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        match self.0 {
            rustx_types::events::types::AttemptFailure::Model { error } => {
                let mut value = serializer.serialize_struct("RuntimeClientAttemptFailure", 4)?;
                value.serialize_field("type", "model")?;
                value.serialize_field("kind", &error.kind)?;
                value.serialize_field("message", &error.message)?;
                value.serialize_field("retry_after_ms", &error.retry_after_ms)?;
                value.end()
            }
            rustx_types::events::types::AttemptFailure::Runtime { error } => {
                let mut value = serializer.serialize_struct("RuntimeClientAttemptFailure", 2)?;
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
) -> Result<ObservationValueChunk, ConversationStoreError> {
    if max_bytes == 0
        || max_bytes > 65_536
        || offset > rustx_types::observation::content::CONTENT_SAFE_INTEGER_MAX
    {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let summary = summary(connection, attempt, through)?;
    let event = summary
        .terminal_sequence
        .filter(|_| summary.failure.is_some())
        .ok_or_else(|| {
            ConversationStoreError::InvalidReference("failure diagnostic source unavailable".into())
        })?;
    if offset > summary.failure_readable_end {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let end = offset
        .checked_add(u64::from(max_bytes))
        .ok_or(ConversationStoreError::InvalidContentRange)?
        .min(summary.failure_readable_end);
    attempt_failure_range(connection, event, offset, end, max_bytes)
}

pub fn failure_at(
    connection: &Connection,
    sequence: u64,
    offset: u64,
    max_bytes: u32,
) -> Result<ObservationValueChunk, ConversationStoreError> {
    if max_bytes == 0
        || max_bytes > 65_536
        || offset > rustx_types::observation::content::CONTENT_SAFE_INTEGER_MAX
    {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let summary = summary_at_sequence(connection, sequence)?
        .ok_or_else(|| storage("native execution fact unavailable"))?;
    let event = summary
        .terminal_sequence
        .filter(|_| summary.failure.is_some())
        .ok_or_else(|| {
            ConversationStoreError::InvalidReference("failure diagnostic source unavailable".into())
        })?;
    if offset > summary.failure_readable_end {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let end = offset
        .checked_add(u64::from(max_bytes))
        .ok_or(ConversationStoreError::InvalidContentRange)?
        .min(summary.failure_readable_end);
    attempt_failure_range(connection, event, offset, end, max_bytes)
}

#[must_use]
pub fn finite_finish_reason(
    reason: &rustx_types::model::finish::ModelFinishReason,
) -> (rustx_types::model::finish::ModelFinishReason, bool) {
    if let rustx_types::model::finish::ModelFinishReason::Other { reason } = reason {
        let mut end = reason.len().min(256);
        while !reason.is_char_boundary(end) {
            end -= 1;
        }
        (
            rustx_types::model::finish::ModelFinishReason::Other {
                reason: reason[..end].into(),
            },
            end < reason.len(),
        )
    } else {
        (reason.clone(), false)
    }
}

fn finish_timing(state: &mut ExecutionLayout) {
    if let Some(end) = state.summary.ended_at {
        let total_duration_ms = state
            .summary
            .started_at
            .filter(|start| *start <= end)
            .and_then(|start| {
                end.signed_duration_since(start)
                    .num_milliseconds()
                    .try_into()
                    .ok()
            });
        let duration = (state.terminals == state.summary.requests
            && !state.duration_invalid
            && state.observed_output)
            .then_some(state.generation_ms);
        #[allow(clippy::cast_precision_loss)]
        let output_tokens_per_second = duration
            .filter(|duration| *duration > 0 && !state.output_invalid)
            .map(|duration| state.output_tokens as f64 * 1000.0 / duration as f64);
        let timing = crate::response::CompletedResponseTiming {
            total_duration_ms,
            ttft_ms: state.first_ttft,
            generation_ms: duration,
            output_tokens_per_second,
        };
        state.summary.timing =
            (timing != crate::response::CompletedResponseTiming::default()).then_some(timing);
    }
}

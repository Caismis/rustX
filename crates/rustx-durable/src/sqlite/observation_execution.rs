//! Exact finite request/response reading aggregates, derived in the native J transaction.
use super::{Connection, ConversationStoreError, OptionalExtension, params, storage};
use crate::observation::{
    AttemptExecutionSummary, AttemptModelName, AttemptModelNamePage, HEADER_PAGE_MAX,
    ObservationValueChunk,
};
use rustx_types::events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_types::runtime::identity::{AttemptId, RequestId};
use serde::Serialize;
use sha2::Digest;
mod storage;
pub type Captured = super::append_facts::Captured<AttemptExecutionSummary>;
#[derive(Default, Serialize)]
struct ExecutionLayout {
    owner_anchor: u64,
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
#[derive(Default)]
pub struct FoldCache(super::append_facts::FoldCache<ExecutionLayout>);
fn layout(
    connection: &Connection,
    attempt: &AttemptId,
    through: u64,
) -> Result<ExecutionLayout, ConversationStoreError> {
    layout_cached(connection, attempt, through, None)
}
fn layout_cached(
    connection: &Connection,
    attempt: &AttemptId,
    through: u64,
    cache: Option<&FoldCache>,
) -> Result<ExecutionLayout, ConversationStoreError> {
    let value = connection
        .prepare_cached(super::event_heads::EXECUTION)
        .and_then(|mut statement| {
            statement.query_row(params![attempt.as_str(), through], |row| {
                read_layout(row, cache)
            })
        })
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        .transpose()?
        .flatten();
    Ok(value.unwrap_or_default())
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
    let bytes: Option<Vec<u8>> = connection
        .prepare_cached("SELECT observation_execution FROM events WHERE sequence=?1")
        .and_then(|mut statement| statement.query_row([sequence], |row| row.get(0)))
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        .flatten();
    bytes
        .map(|bytes| decode_summary(&bytes, prepared))
        .transpose()
}
pub fn decode_summary(
    bytes: &[u8],
    prepared: Option<&Captured>,
) -> Result<AttemptExecutionSummary, ConversationStoreError> {
    if let Some(value) = prepared.and_then(|capture| capture.reuse(bytes)) {
        return Ok(value);
    }
    decode_layout(bytes).map(|layout| layout.summary)
}

pub fn summary(
    connection: &Connection,
    attempt: &AttemptId,
    through: u64,
) -> Result<AttemptExecutionSummary, ConversationStoreError> {
    summary_prepared(connection, attempt, through, None)
}
pub fn summary_prepared(
    connection: &Connection,
    attempt: &AttemptId,
    through: u64,
    prepared: Option<&Captured>,
) -> Result<AttemptExecutionSummary, ConversationStoreError> {
    let Some(prepared) = prepared else {
        return Ok(layout(connection, attempt, through)?.summary);
    };
    let bytes: Option<Vec<u8>> = connection
        .prepare_cached(super::event_heads::EXECUTION)
        .and_then(|mut statement| {
            statement.query_row(params![attempt.as_str(), through], |row| row.get(0))
        })
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    bytes.map_or_else(
        || Ok(AttemptExecutionSummary::default()),
        |bytes| {
            prepared
                .reuse(&bytes)
                .map_or_else(|| decode_layout(&bytes).map(|layout| layout.summary), Ok)
        },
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
    Ok(selected_layout(connection, sequence, through)?.summary)
}
fn selected_layout(
    connection: &Connection,
    sequence: u64,
    through: u64,
) -> Result<ExecutionLayout, ConversationStoreError> {
    Ok(selected_layout_with_proof(connection, sequence, through)?.0)
}
/// The original selected layout defines the current-prefix hole interval;
/// the latest owner layout may be a different row and must also be watched.
pub fn summary_selected_with_proof(
    connection: &Connection,
    sequence: u64,
    through: u64,
) -> Result<(AttemptExecutionSummary, u64, u64), ConversationStoreError> {
    let (layout, anchor, latest) = selected_layout_with_proof(connection, sequence, through)?;
    Ok((layout.summary, anchor, latest))
}
fn selected_layout_with_proof(
    connection: &Connection,
    sequence: u64,
    through: u64,
) -> Result<(ExecutionLayout, u64, u64), ConversationStoreError> {
    let selected = layout_at(connection, sequence)?;
    let missing:bool=connection.prepare_cached("SELECT EXISTS(SELECT 1 FROM events INDEXED BY events_owner_holes_idx WHERE observation_owner_holes>0 AND observation_owner_holes IN (1,3,5,7) AND sequence>=?1 AND sequence<=?2)").and_then(|mut statement| statement.query_row(params![selected.owner_anchor,through],|row|row.get(0))).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    if missing {
        return Err(storage("native execution header evidence unavailable"));
    }
    let latest:u64=connection.prepare_cached("SELECT sequence FROM events INDEXED BY events_execution_owner_idx WHERE observation_execution_owner=?1 AND observation_execution IS NOT NULL AND sequence<=?2 ORDER BY sequence DESC LIMIT 1").and_then(|mut statement| statement.query_row(params![selected.owner_anchor,through],|row|row.get(0))).map_err(|error|crate::sqlite::sqlite_error(&error,"native execution owner header unavailable"))?;
    let anchor = selected.owner_anchor;
    let layout = if latest == sequence {
        selected
    } else {
        layout_at(connection, latest)?
    };
    Ok((layout, anchor, latest))
}
pub struct Prepared {
    pub capture: Captured,
    pub owner: u64,
    model: Option<PreparedModel>,
}
struct PreparedModel {
    ordinal: u64,
    request_encoded_bytes: u64,
    hash: Vec<u8>,
    encoded_bytes: u64,
}
impl Prepared {
    pub fn insert_dependencies(
        &self,
        connection: &Connection,
        event: &RuntimeEventEnvelope,
    ) -> Result<(), ConversationStoreError> {
        if let Some(model) = &self.model {
            insert_model(connection, event, self.owner, &self.capture.value, model)?;
        }
        Ok(())
    }
}
#[allow(clippy::too_many_lines)] // One exhaustive mapping of execution facts.
pub fn event(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
) -> Result<Option<Captured>, ConversationStoreError> {
    let Some(prepared) = prepare(connection, event, false)? else {
        return Ok(None);
    };
    connection.prepare_cached("UPDATE events SET observation_execution=?2,observation_execution_owner=?3 WHERE sequence=?1").and_then(|mut statement| statement.execute(params![event.sequence, prepared.capture.bytes, prepared.owner]))
        .map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    Ok(Some(prepared.capture))
}
#[allow(clippy::too_many_lines)] // One finite execution transition and its exact FK child parameters.
pub fn prepare(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    pending: bool,
) -> Result<Option<Prepared>, ConversationStoreError> {
    prepare_cached(connection, event, pending, None)
}
#[allow(clippy::too_many_lines)]
pub fn prepare_cached(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    pending: bool,
    cache: Option<&FoldCache>,
) -> Result<Option<Prepared>, ConversationStoreError> {
    let Some(attempt) = &event.attempt_id else {
        return Ok(None);
    };
    if !matches!(
        event.event,
        RuntimeEvent::AttemptStarted { .. }
            | RuntimeEvent::AssistantMessageCommitted { .. }
            | RuntimeEvent::AttemptCompleted { .. }
            | RuntimeEvent::AttemptCancelled { .. }
            | RuntimeEvent::AttemptFailed { .. }
            | RuntimeEvent::AttemptTimedOut { .. }
            | RuntimeEvent::AttemptLimitExceeded { .. }
    ) && !matches!(
        &event.event,
        RuntimeEvent::ModelRequestStarted {
            owner: crate::model::snapshot::ModelRequestOwner::Agent { .. },
            ..
        } | RuntimeEvent::ModelRequestCompleted {
            owner: crate::model::snapshot::ModelRequestOwner::Agent { .. },
            ..
        } | RuntimeEvent::ModelRequestFailed {
            owner: crate::model::snapshot::ModelRequestOwner::Agent { .. },
            ..
        }
    ) {
        return Ok(None);
    }
    let mut state = layout_cached(connection, attempt, event.sequence.saturating_sub(1), cache)?;
    if state.owner_anchor == 0 {
        state.owner_anchor = event.sequence;
    }
    let mut model_insert = None;
    match &event.event {
        RuntimeEvent::AttemptStarted { .. } => {
            state.summary.started_at = Some(event.timestamp);
        }
        RuntimeEvent::ModelRequestStarted {
            request_id, model, ..
        } => {
            model_insert = request_started(connection, event, request_id, model, &mut state)?;
            if !pending && let Some(model) = model_insert.take() {
                insert_model(
                    connection,
                    event,
                    state.owner_anchor,
                    &state.summary,
                    &model,
                )?;
            }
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
                &mut state,
            )?;
        }
        RuntimeEvent::AssistantMessageCommitted {
            message_id,
            aborted: false,
        } => {
            state.summary.closing_message_id =
                (message_id.as_str().len() <= 256).then(|| message_id.clone());
            state.summary.closing_ledger_position = connection
                .prepare_cached("SELECT position FROM message_ledger WHERE message_id=?1")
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
    let mut prepared = seal_execution_cached(state, cache)?;
    prepared.model = model_insert;
    Ok(Some(prepared))
}
fn seal_execution_cached(
    mut state: ExecutionLayout,
    cache: Option<&FoldCache>,
) -> Result<Prepared, ConversationStoreError> {
    state.summary.models_next_offset = ((state.summary.models.len() as u64)
        < state.summary.models_total)
        .then_some(state.summary.models.len() as u64);
    finish_timing(&mut state);
    let bytes = loop {
        if let Some(bytes) = storage::encode(&state) {
            break bytes;
        }
        if state.summary.models.pop().is_none() {
            return Err(storage("native execution essentials exceed header bound"));
        }
        state.summary.models_next_offset = Some(state.summary.models.len() as u64);
    };
    let owner = state.owner_anchor;
    let value = if let Some(cache) = cache {
        let summary = state.summary.clone();
        if let Some(timing) = &mut state.summary.timing {
            timing.output_tokens_per_second = timing
                .output_tokens_per_second
                .filter(|value| value.is_finite());
        }
        cache.0.remember(&bytes, state);
        summary
    } else {
        state.summary
    };
    Ok(Prepared {
        model: None,
        owner,
        capture: Captured { bytes, value },
    })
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
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    request_id: &RequestId,
    model: &str,
    state: &mut ExecutionLayout,
) -> Result<Option<PreparedModel>, ConversationStoreError> {
    state.summary.requests = state
        .summary
        .requests
        .checked_add(1)
        .ok_or_else(|| storage("request count exhausted"))?;
    state.first_request_sequence.get_or_insert(event.sequence);
    state.summary.last_request_sequence = Some(event.sequence);
    state.summary.last_request_id = (request_id.as_str().len() <= 512).then(|| request_id.clone());
    state.summary.last_request_id_source = (state.summary.last_request_id.is_none()).then(|| {
        request_source(
            event.sequence,
            super::observation_request_summary::serialized_bytes(&request_id.as_str())
                .expect("borrowed string encodes"),
        )
    });
    let model_hash: Vec<u8> = sha2::Sha256::digest(model.as_bytes()).to_vec();
    let known: bool = connection
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM observation_models WHERE owner_anchor=?1 AND model_hash=?2)",
        )
        .and_then(|mut statement| {
            statement.query_row(params![state.owner_anchor, model_hash], |row| row.get(0))
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    if !known {
        let ordinal = state.summary.models_total;
        let end = super::observation_request_summary::serialized_bytes(&model)?;
        let request_encoded_bytes =
            super::observation_request_summary::serialized_bytes(&request_id.as_str())?;
        state.summary.models_total += 1;
        if ordinal == state.summary.models.len() as u64
            && ordinal < HEADER_PAGE_MAX as u64
            && end > 0
            && end <= 1024
        {
            state.summary.models.push(model.to_owned());
            if rustx_types::observation::bounded::bounded_bytes(&state.summary, 12_288).is_none() {
                state.summary.models.pop();
            }
        }
        return Ok(Some(PreparedModel {
            ordinal,
            request_encoded_bytes,
            hash: model_hash,
            encoded_bytes: end,
        }));
    }
    Ok(None)
}
fn insert_model(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    owner: u64,
    summary: &AttemptExecutionSummary,
    model: &PreparedModel,
) -> Result<(), ConversationStoreError> {
    connection.prepare_cached("INSERT INTO observation_models(owner_anchor,ordinal,first_sequence,request_alias,request_encoded_bytes,model_hash,encoded_bytes) VALUES(?1,?2,?3,?4,?5,?6,?7)").and_then(|mut statement| statement.execute(params![owner,model.ordinal,event.sequence,summary.last_request_id.as_ref().map(RequestId::as_str),model.request_encoded_bytes,model.hash,model.encoded_bytes])).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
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
    let start:Option<u64>=connection.prepare_cached("SELECT sequence FROM events INDEXED BY events_request_id_kind_idx WHERE event_request_id=?1 AND event_kind='model_request_started' AND sequence<?2 ORDER BY sequence DESC LIMIT 1").and_then(|mut statement| statement.query_row(params![request_id.as_str(),event.sequence],|row|row.get(0))).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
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
    let state = layout(connection, attempt, through)?;
    let summary = state.summary;
    if offset > summary.models_total {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let mut statement=connection.prepare("SELECT ordinal,request_alias,request_encoded_bytes,first_sequence,encoded_bytes FROM observation_models WHERE owner_anchor=?1 AND ordinal>=?2 AND ordinal<?3 AND first_sequence<=?4 ORDER BY ordinal LIMIT ?5").map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let rows = statement
        .query_map(
            params![
                state.owner_anchor,
                offset,
                summary.models_total,
                through,
                limit
            ],
            |row| {
                Ok((
                    row.get::<_, u64>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, u64>(2)?,
                    row.get::<_, u64>(3)?,
                    row.get::<_, u64>(4)?,
                ))
            },
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut names = Vec::with_capacity(limit);
    for row in rows {
        let (ordinal, request_id, request_encoded_bytes, source_sequence, encoded_bytes) =
            row.map_err(|error| storage(error.to_string()))?;
        if encoded_bytes == 0 {
            return Err(storage("native model name layout unavailable"));
        }
        let request_id = request_id.map(RequestId::new);
        let value = if (2..=1024).contains(&encoded_bytes) {
            Some(
                serde_json::from_slice(
                    &model_name_range(connection, source_sequence, 0, encoded_bytes)?.bytes,
                )
                .map_err(|error| storage(error.to_string()))?,
            )
        } else {
            None
        };
        names.push(AttemptModelName {
            ordinal,
            request_id_source: request_id
                .is_none()
                .then(|| request_source(source_sequence, request_encoded_bytes)),
            request_id,
            source_sequence,
            encoded_bytes,
            value,
        });
    }
    let next = offset
        .checked_add(names.len() as u64)
        .ok_or_else(|| storage("models offset exhausted"))?;
    Ok(AttemptModelNamePage {
        total: summary.models_total,
        offset,
        names,
        next_offset: (next < summary.models_total).then_some(next),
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
    if max_bytes == 0
        || max_bytes > 65_536
        || offset > rustx_types::observation::content::CONTENT_SAFE_INTEGER_MAX
    {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let state = layout(connection, attempt, through)?;
    let total = state.summary.models_total;
    let source:Option<(u64,u64)>=connection.prepare_cached("SELECT first_sequence,encoded_bytes FROM observation_models WHERE owner_anchor=?1 AND ordinal=?2 AND ordinal<?3 AND first_sequence<=?4").and_then(|mut statement| statement.query_row(params![state.owner_anchor,ordinal,total,through],|row|Ok((row.get(0)?,row.get(1)?)))).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let (request, end) = source.ok_or_else(|| {
        ConversationStoreError::InvalidReference("model name source unavailable".into())
    })?;
    if end == 0 {
        return Err(storage("native model name read layout unavailable"));
    }
    if offset > end {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let next = offset
        .checked_add(u64::from(max_bytes))
        .ok_or(ConversationStoreError::InvalidContentRange)?
        .min(end);
    model_name_range(connection, request, offset, next)
}

pub fn models_at(
    connection: &Connection,
    sequence: u64,
    through: u64,
    offset: u64,
    limit: usize,
) -> Result<AttemptModelNamePage, ConversationStoreError> {
    if limit == 0 || limit > HEADER_PAGE_MAX {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let state = selected_layout(connection, sequence, through)?;
    let summary = state.summary;
    if offset > summary.models_total {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let mut statement=connection.prepare("SELECT ordinal,request_alias,request_encoded_bytes,first_sequence,encoded_bytes FROM observation_models WHERE owner_anchor=?1 AND ordinal>=?2 AND ordinal<?3 AND first_sequence<=?4 ORDER BY ordinal LIMIT ?5").map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let rows = statement
        .query_map(
            params![
                state.owner_anchor,
                offset,
                summary.models_total,
                through,
                limit
            ],
            |row| {
                Ok((
                    row.get::<_, u64>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, u64>(2)?,
                    row.get::<_, u64>(3)?,
                    row.get::<_, u64>(4)?,
                ))
            },
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut names = Vec::with_capacity(limit);
    for row in rows {
        let (ordinal, request_id, request_encoded_bytes, source_sequence, encoded_bytes) =
            row.map_err(|error| storage(error.to_string()))?;
        if encoded_bytes == 0 {
            return Err(storage("native model name layout unavailable"));
        }
        let request_id = request_id.map(RequestId::new);
        let value = if (2..=1024).contains(&encoded_bytes) {
            Some(
                serde_json::from_slice(
                    &model_name_range(connection, source_sequence, 0, encoded_bytes)?.bytes,
                )
                .map_err(|error| storage(error.to_string()))?,
            )
        } else {
            None
        };
        names.push(AttemptModelName {
            ordinal,
            request_id_source: request_id
                .is_none()
                .then(|| request_source(source_sequence, request_encoded_bytes)),
            request_id,
            source_sequence,
            encoded_bytes,
            value,
        });
    }
    let next = offset
        .checked_add(names.len() as u64)
        .ok_or_else(|| storage("models offset exhausted"))?;
    Ok(AttemptModelNamePage {
        total: summary.models_total,
        offset,
        names,
        next_offset: (next < summary.models_total).then_some(next),
    })
}
pub fn model_value_at(
    connection: &Connection,
    sequence: u64,
    through: u64,
    ordinal: u64,
    offset: u64,
    max_bytes: u32,
) -> Result<ObservationValueChunk, ConversationStoreError> {
    if max_bytes == 0
        || max_bytes > 65_536
        || offset > rustx_types::observation::content::CONTENT_SAFE_INTEGER_MAX
    {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let state = selected_layout(connection, sequence, through)?;
    let total = state.summary.models_total;
    let source:Option<(u64,u64)>=connection.prepare_cached("SELECT first_sequence,encoded_bytes FROM observation_models WHERE owner_anchor=?1 AND ordinal=?2 AND ordinal<?3 AND first_sequence<=?4").and_then(|mut statement| statement.query_row(params![state.owner_anchor,ordinal,total,through],|row|Ok((row.get(0)?,row.get(1)?)))).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let (request, end) = source.ok_or_else(|| {
        ConversationStoreError::InvalidReference("model name source unavailable".into())
    })?;
    if end == 0 {
        return Err(storage("native model name read layout unavailable"));
    }
    if offset > end {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let next = offset
        .checked_add(u64::from(max_bytes))
        .ok_or(ConversationStoreError::InvalidContentRange)?
        .min(end);
    model_name_range(connection, request, offset, next)
}

fn model_name_range(
    connection: &Connection,
    sequence: u64,
    offset: u64,
    end: u64,
) -> Result<ObservationValueChunk, ConversationStoreError> {
    let Some(event) = super::journal::find_event_at_sequence(connection, sequence)? else {
        return Err(storage("native model name unavailable"));
    };
    let RuntimeEvent::ModelRequestStarted { model, .. } = event.event else {
        return Err(storage("native model name unavailable"));
    };
    let max = u32::try_from(end - offset)
        .map_err(|_| ConversationStoreError::InvalidContentRange)?
        .max(1);
    super::content::value_chunk(&super::content::canonical_json(&model)?, offset, max)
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
    let summary = layout_at(connection, sequence)?.summary;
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

fn layout_at(
    connection: &Connection,
    sequence: u64,
) -> Result<ExecutionLayout, ConversationStoreError> {
    let state = connection
        .prepare_cached("SELECT observation_execution,observation_execution_owner FROM events WHERE sequence=?1")
        .and_then(|mut statement| statement.query_row([sequence], |row| read_layout(row, None)))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    state?.ok_or_else(|| storage("native execution header unavailable"))
}

// Numeric model keys may only be used after the current header agrees with
// its own observation-domain owner column, including on a fold-cache hit.
fn read_layout(
    row: &rusqlite::Row<'_>,
    cache: Option<&FoldCache>,
) -> rusqlite::Result<Result<Option<ExecutionLayout>, ConversationStoreError>> {
    let owner: Option<u64> = row.get(1)?;
    let state = super::append_facts::read_fold(row, cache.map(|cache| &cache.0), decode_layout)?;
    Ok(state.and_then(|state| {
        if state
            .as_ref()
            .is_some_and(|state| state.owner_anchor == 0 || Some(state.owner_anchor) != owner)
        {
            return Err(storage("native execution owner relationship corrupt"));
        }
        Ok(state)
    }))
}

fn decode_layout(bytes: &[u8]) -> Result<ExecutionLayout, ConversationStoreError> {
    storage::decode(bytes)
}

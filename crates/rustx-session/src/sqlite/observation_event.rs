//! Bounded event headers. Small facts are read directly. Large payloads keep a seekable preview.
use super::{Connection, OptionalExtension, StoreError, sqlite_error, storage};
use crate::observation::{
    ObservationEventField, ObservationEventWitness, ObservationValueChunk, RequestObservationPage,
};
use crate::sqlite::statements::FixedStatements;
use rustx_events::types::RuntimeEventEnvelope;
pub(super) mod inline;
mod storage;
pub fn encode_witness(value: &ObservationEventWitness) -> Result<Vec<u8>, StoreError> {
    storage::encode(value)
}
/// The message and cursor being inserted have no stored row to read yet.
pub(super) struct PendingEvent<'a> {
    pub(super) transcript_cursor: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
    pub(super) message: Option<&'a super::canonical::ledger::PendingMessage<'a>>,
}
pub(super) const INLINE_LIMIT: usize = 16 * 1024;

fn paths(selected: Option<&[&str]>) -> Vec<Vec<String>> {
    selected
        .unwrap_or(&[
            "type",
            "operation_id",
            "tool_call_id",
            "tool_id",
            "progress",
            "error",
            "reason",
            "finish_reason",
            "limit",
            "generation",
            "checkpoint_id",
            "activation_id",
            "tokens_before",
            "estimated_tokens_after",
            "occupancy",
            "tools_completed",
            "result.status",
            "result.duration_ms",
            "result.exit_code",
            "result.truncation",
            "result.managed_output",
            "result.artifacts",
            "result.deliveries",
            "result.content",
        ])
        .iter()
        .map(|path| {
            std::iter::once("event".into())
                .chain(path.split('.').map(str::to_owned))
                .collect()
        })
        .collect()
}
fn selected_paths(event: &rustx_events::types::RuntimeEvent) -> Option<&'static [&'static str]> {
    use rustx_events::types::RuntimeEvent as Event;
    match event {
        Event::CompactionChunkAccepted { .. }
        | Event::CompactionOperationUpdated { .. }
        | Event::AttemptStarted { .. }
        | Event::AttemptTimedOut { .. }
        | Event::TurnStarted
        | Event::TurnCompleted
        | Event::ModelRequestStarted { .. }
        | Event::ContextContributionEmitted { .. }
        | Event::InboundTurnAdopted { .. }
        | Event::AssistantMessageCommitted { .. }
        | Event::ModelRetryScheduled { .. } => Some(&["type"]),
        Event::AttemptCompleted { .. } => Some(&["type", "finish_reason"]),
        Event::ModelRequestCompleted { .. } => Some(&["type", "finish_reason", "generation"]),
        Event::ModelRequestFailed { .. } => Some(&["type", "error", "generation"]),
        Event::AttemptFailed { .. } => Some(&["type", "error"]),
        Event::AuxiliaryCallStarted { .. } => Some(&[
            "type",
            "call_id",
            "purpose",
            "trigger",
            "business_source",
            "input",
            "semantic_input_fingerprint",
            "invocation_fingerprint",
            "selected_message_ids",
        ]),
        Event::AuxiliaryCallSettled { .. } => {
            Some(&["type", "call_id", "outcome", "request_evidence"])
        }
        Event::ToolExecutionProgress { .. } => {
            Some(&["type", "tool_call_id", "tool_id", "progress"])
        }
        _ => None,
    }
}
#[cfg(any(test, feature = "test-hooks"))]
thread_local! {static PREVIEW_WORK:std::cell::Cell<(usize,usize)>=const{std::cell::Cell::new((0,0))};}
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_preview_work() -> (usize, usize) {
    PREVIEW_WORK.with(|work| work.replace((0, 0)))
}
fn insert(
    value: &mut serde_json::Map<String, serde_json::Value>,
    path: &[String],
    field: serde_json::Value,
) {
    if path.len() == 1 {
        value.insert(path[0].clone(), field);
        return;
    }
    let target = value
        .entry(path[0].clone())
        .or_insert_with(|| serde_json::json!({}));
    if !target.is_object() {
        *target = serde_json::json!({});
    }
    if let Some(target) = target.as_object_mut() {
        insert(target, &path[1..], field);
    }
}
fn semantic_preview(value: serde_json::Value) -> (serde_json::Value, bool) {
    fn trim(value: serde_json::Value, nodes: &mut usize) -> (serde_json::Value, bool) {
        if *nodes >= 32 {
            return (serde_json::Value::Null, true);
        }
        *nodes += 1;
        match value {
            serde_json::Value::String(text) if text.len() > 256 => {
                let mut end = 256;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                (serde_json::Value::String(text[..end].to_owned()), true)
            }
            serde_json::Value::Array(items) => {
                let mut changed = items.len() > 8;
                let values = items
                    .into_iter()
                    .take(8)
                    .map(|value| {
                        let (value, trimmed) = trim(value, nodes);
                        changed |= trimmed;
                        value
                    })
                    .collect();
                (serde_json::Value::Array(values), changed)
            }
            serde_json::Value::Object(items) => {
                let mut changed = items.len() > 16;
                let values = items
                    .into_iter()
                    .take(16)
                    .map(|(key, value)| {
                        let (value, trimmed) = trim(value, nodes);
                        changed |= trimmed;
                        (key, value)
                    })
                    .collect();
                (serde_json::Value::Object(values), changed)
            }
            value => (value, false),
        }
    }
    trim(value, &mut 0)
}

fn canonical_ledger_position(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    pending: Option<&PendingEvent<'_>>,
) -> Result<Option<u64>, StoreError> {
    use rustx_events::types::RuntimeEvent;

    if let Some(message) = pending.and_then(|pending| pending.message) {
        return Ok(Some(message.ordinal));
    }
    let (RuntimeEvent::ToolMessageCommitted { message_id, .. }
    | RuntimeEvent::AssistantMessageCommitted { message_id, .. }) = &event.event
    else {
        return Ok(None);
    };
    connection
        .query_row_cached(
            "SELECT message_ordinal FROM conversation_entries WHERE message_id=?1",
            [message_id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))
}
fn prefix(text: &str) -> &str {
    let mut end = text.len().min(256);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
/// The static name is derived from the same event vocabulary as the native
/// tag. No event payload is encoded merely to identify its variant.
#[must_use]
pub fn native_kind(value: &rustx_events::types::RuntimeEvent) -> &str {
    value.as_ref()
}
fn tool_status(status: &rustx_transcript::tools::types::ToolExecutionStatus) -> serde_json::Value {
    use rustx_transcript::tools::types::ToolExecutionStatus as Status;
    match status {
        Status::Success => serde_json::json!({"type":"success"}),
        Status::Failed { error } => serde_json::json!({"type":"failed","error":prefix(error)}),
        Status::Denied { reason } => serde_json::json!({"type":"denied","reason":prefix(reason)}),
        Status::Cancelled { reason, phase } => {
            serde_json::json!({"type":"cancelled","reason":reason,"phase":phase})
        }
        Status::TimedOut => serde_json::json!({"type":"timed_out"}),
        Status::OutcomeUnknown { detail } => {
            serde_json::json!({"type":"outcome_unknown","detail":prefix(detail)})
        }
    }
}
fn model_error(error: &rustx_model::error::ModelError) -> serde_json::Value {
    serde_json::json!({"kind":error.kind,"message":prefix(&error.message),"retry_disposition":error.retry_disposition,"retry_after_ms":error.retry_after_ms.map(|value|value.to_string()),"provider_code":error.provider_code.as_deref().map(prefix),"context_overflow":crate::observation::bounded::structural_value(&error.context_overflow),"malformed_tool_proposal":crate::observation::bounded::structural_value(&error.malformed_tool_proposal),"timeout_phase":error.timeout_phase,"generation":crate::observation::bounded::structural_value(&error.generation)})
}
#[allow(clippy::too_many_lines)]
fn terminal_fields(
    event: &RuntimeEventEnvelope,
    value: &mut serde_json::Value,
) -> Result<(), StoreError> {
    use rustx_events::types::RuntimeEvent as Event;
    identity_fields(event, value)?;
    match &event.event {
        Event::AttemptCompleted { finish_reason, .. }
        | Event::ModelRequestCompleted { finish_reason, .. } => {
            value["finish_reason"] = serde_json::to_value(
                super::observation_execution::finite_finish_reason(finish_reason).0,
            )
            .map_err(|error| storage(error.to_string()))?;
        }
        Event::AttemptCancelled { reason, .. } | Event::WorkflowCancelled { reason, .. } => {
            value["reason"] = serde_json::json!(reason);
        }
        Event::AttemptLimitExceeded { limit, .. } => value["limit"] = serde_json::json!(limit),
        Event::AttemptFailed {
            error: rustx_events::types::AttemptFailure::Model { error },
            ..
        } => value["error"] = serde_json::json!({"type":"model","error":model_error(error)}),
        Event::AttemptFailed { error, .. } => {
            if event.attempt_id.is_some()
                && let crate::observation::failure::ViewAttemptFailure::Runtime { error } =
                    crate::observation::failure::finite_attempt_failure(error).0
            {
                value["error"] = serde_json::json!({"type":"runtime","error":error});
            }
        }
        Event::ModelRequestFailed { error, .. } => value["error"] = model_error(error),
        Event::ToolExecutionCompleted { result, .. } => {
            value["result"] = serde_json::json!({"status":tool_status(&result.status),"duration_ms":result.duration_ms.to_string(),"exit_code":result.exit_code,"truncation":crate::observation::bounded::structural_value(&result.truncation),"content":[],"artifacts":[],"deliveries":[]});
        }
        Event::CompactionFailed {
            error,
            operation_id,
        } => {
            value["operation_id"] = serde_json::json!(operation_id);
            value["error"] = serde_json::json!(prefix(error));
        }
        Event::ToolExecutionFailed { error, .. } => {
            value["error"] = serde_json::json!(prefix(error));
        }
        Event::WorkflowFailed {
            diagnostic, status, ..
        } => {
            value["diagnostic"] = serde_json::json!(prefix(diagnostic));
            value["status"] = tool_status(status);
        }
        Event::SubagentTerminalPublished {
            state,
            physical_settlement_proven,
            ..
        }
        | Event::SubagentTerminalSettled {
            state,
            physical_settlement_proven,
            ..
        } => {
            value["state"] = serde_json::json!(state);
            value["physical_settlement_proven"] = serde_json::json!(physical_settlement_proven);
        }
        Event::BackgroundTerminalPublished { state, .. } => {
            value["state"] = serde_json::json!(state);
        }
        Event::CompactionChunkAccepted {
            operation_id,
            accepted_fragments,
            source_manifest,
            generation,
        } => {
            value["operation_id"] = serde_json::json!(operation_id);
            value["accepted_fragments"] = serde_json::json!(accepted_fragments);
            value["source_manifest"] = serde_json::json!(source_manifest);
            value["generation"] = serde_json::json!(generation);
        }
        Event::CompactionStarted { operation_id, mode } => {
            value["operation_id"] = serde_json::json!(operation_id);
            value["mode"] = serde_json::json!(mode);
        }
        Event::CompactionOperationUpdated { status } => {
            value["status"] = serde_json::json!(status);
        }
        Event::CompactionSkipped { operation_id } | Event::CompactionCancelled { operation_id } => {
            value["operation_id"] = serde_json::json!(operation_id);
        }
        Event::CompactionCompleted {
            generation,
            checkpoint_id,
            activation_id,
            tokens_before,
            estimated_tokens_after,
            occupancy,
            ..
        } => {
            value["generation"] = serde_json::json!(generation.to_string());
            value["checkpoint_id"] = serde_json::json!(checkpoint_id);
            value["activation_id"] = serde_json::json!(activation_id.0.to_string());
            value["tokens_before"] = crate::observation::bounded::structural_value(tokens_before)
                .unwrap_or(serde_json::Value::Null);
            value["estimated_tokens_after"] = serde_json::json!(estimated_tokens_after.to_string());
            value["occupancy"] = crate::observation::bounded::structural_value(occupancy)
                .unwrap_or(serde_json::Value::Null);
        }
        _ => {}
    }
    Ok(())
}
fn mandatory_capture(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    pending: Option<&PendingEvent<'_>>,
) -> Result<ObservationEventWitness, StoreError> {
    let event_kind = native_kind(&event.event);
    let mut value = serde_json::json!({"type":event_kind});
    terminal_fields(event, &mut value)?;
    let occupancy = super::observation_occupancy::witness(connection, event)?;
    let missing = matches!(
        event.event,
        rustx_events::types::RuntimeEvent::CompactionCompleted { .. }
    ) && occupancy.is_none();
    let witness = ObservationEventWitness {
        entry_position: None,
        trace_total: None,
        occupancy,
        source_unavailable: missing,
        transcript_cursor: pending.and_then(|pending| pending.transcript_cursor),
        sequence: event.sequence,
        event_id: (event.event_id.as_str().len() <= 256).then(|| event.event_id.clone()),
        attempt_id: event
            .attempt_id
            .as_ref()
            .filter(|id| id.as_str().len() <= 256)
            .cloned(),
        turn_id: event
            .turn_id
            .as_ref()
            .filter(|id| id.as_str().len() <= 256)
            .cloned(),
        owner: event
            .event
            .model_request_owner()
            .map(crate::observation::RequestOwnerKind::from),
        auxiliary_call_id: event.event.auxiliary_call_id().cloned(),
        timestamp: event.timestamp,
        event_kind: event_kind.to_owned(),
        tool_occurrence: event.tool_occurrence.clone(),
        canonical_ledger_position: canonical_ledger_position(connection, event, pending)?,
        value,
        fields: Vec::new(),
        deferred: true,
    };
    Ok(witness)
}

pub struct SourceCapture {
    pub available: bool,
    pub witness: ObservationEventWitness,
}
pub(super) fn capture(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    pending: Option<&PendingEvent<'_>>,
) -> Result<Option<SourceCapture>, StoreError> {
    let captured = super::optional_display_value(capture_with_paths(
        connection,
        event,
        selected_paths(&event.event),
        pending,
    ))?;
    if captured.is_some() {
        return Ok(captured);
    }
    super::optional_display_value(
        mandatory_capture(connection, event, pending).map(|witness| SourceCapture {
            available: false,
            witness,
        }),
    )
}

fn direct_value(
    event: &RuntimeEventEnvelope,
    selected: Option<&[&str]>,
) -> Result<Option<serde_json::Map<String, serde_json::Value>>, StoreError> {
    use rustx_events::types::RuntimeEvent as Event;
    let finish = match (&event.event, selected) {
        (_, Some(["type"])) => None,
        (Event::AttemptCompleted { finish_reason, .. }, Some(["type", "finish_reason"]))
        | (
            Event::ModelRequestCompleted { finish_reason, .. },
            Some(["type", "finish_reason", "generation"]),
        ) => {
            if matches!(finish_reason, rustx_transcript::model::finish::ModelFinishReason::Other { reason } if reason.len()>256)
            {
                return Ok(None);
            }
            Some(finish_reason)
        }
        _ => return Ok(None),
    };
    let mut value = serde_json::Map::new();
    value.insert("type".into(), native_kind(&event.event).into());
    if let Some(finish) = finish {
        value.insert(
            "finish_reason".into(),
            serde_json::to_value(finish).map_err(|error| storage(error.to_string()))?,
        );
    }
    Ok(Some(value))
}

#[cfg(test)]
pub(super) fn take_capture_work() -> (usize, usize) {
    super::query_work::display(|work| {
        (
            std::mem::take(&mut work.sources),
            std::mem::take(&mut work.direct),
        )
    })
}

#[allow(clippy::too_many_lines)]
fn capture_with_paths(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    selected: Option<&[&str]>,
    pending: Option<&PendingEvent<'_>>,
) -> Result<SourceCapture, StoreError> {
    let mut fields = Vec::new();
    let mut inline_terminal = None;
    let direct = direct_value(event, selected)?;
    let value = if let Some(value) = direct {
        #[cfg(test)]
        super::query_work::display(|work| work.direct += 1);
        value
    } else {
        #[cfg(test)]
        super::query_work::display(|work| work.sources += 1);
        let source = crate::read_layout::SeekableObservationSource::new(event).map_err(storage)?;
        let source = inline::Source::new(source)?;
        let mut value = serde_json::Map::new();
        if selected.is_none() {
            let terminal = match event.event {
                rustx_events::types::RuntimeEvent::ToolExecutionCompleted { .. } => Some("result"),
                rustx_events::types::RuntimeEvent::ToolExecutionFailed { .. } => Some("error"),
                _ => None,
            };
            inline_terminal = indexed_root_previews(&source, &mut value, &mut fields, terminal)?;
        }
        indexed_field_previews(&source, &mut value, &mut fields, selected)?;
        value
    };
    let event_kind = value
        .get("type")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| storage("native event witness missing semantic family"))?
        .to_owned();
    // The foreground view links to the original tool field even when its
    // preview fits. Preserve that extent without marking it as deferred.
    let deferred = !fields.is_empty();
    fields.extend(inline_terminal);
    fields.truncate(32);
    let mut semantic = serde_json::Value::Object(value);
    terminal_fields(event, &mut semantic)?;
    let value = semantic
        .as_object()
        .cloned()
        .ok_or_else(|| storage("native witness semantic header unavailable"))?;
    let occupancy = super::observation_occupancy::witness(connection, event)?;
    let missing = matches!(
        event.event,
        rustx_events::types::RuntimeEvent::CompactionCompleted { .. }
    ) && occupancy.is_none();
    let witness = ObservationEventWitness {
        entry_position: None,
        trace_total: None,
        occupancy,
        source_unavailable: missing,
        transcript_cursor: pending.and_then(|pending| pending.transcript_cursor),
        sequence: event.sequence,
        event_id: (event.event_id.as_str().len() <= 256).then(|| event.event_id.clone()),
        attempt_id: event
            .attempt_id
            .as_ref()
            .filter(|id| id.as_str().len() <= 256)
            .cloned(),
        turn_id: event
            .turn_id
            .as_ref()
            .filter(|id| id.as_str().len() <= 256)
            .cloned(),
        owner: event
            .event
            .model_request_owner()
            .map(crate::observation::RequestOwnerKind::from),
        auxiliary_call_id: event.event.auxiliary_call_id().cloned(),
        timestamp: event.timestamp,
        event_kind,
        tool_occurrence: event.tool_occurrence.clone(),
        canonical_ledger_position: canonical_ledger_position(connection, event, pending)?,
        value: serde_json::Value::Object(value),
        deferred,
        fields,
    };
    Ok(SourceCapture {
        available: !missing,
        witness,
    })
}

fn source_at(
    connection: &Connection,
    sequence: u64,
    through: u64,
) -> Result<inline::Source, StoreError> {
    if sequence == 0 || sequence > through {
        return Err(StoreError::InvalidReference(
            "event outside native read cut".into(),
        ));
    }
    inline::Source::load(connection, sequence)
}
pub fn kind(
    connection: &Connection,
    sequence: u64,
    through: u64,
) -> Result<Option<String>, StoreError> {
    if sequence == 0 || sequence > through {
        return Err(StoreError::InvalidReference(
            "event outside native read cut".into(),
        ));
    }
    let kind: Option<Option<String>> = connection
        .query_row_cached(
            "SELECT kind FROM conversation_entries WHERE wire_sequence=?1",
            [sequence],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    match kind {
        Some(Some(kind)) => Ok(Some(kind)),
        Some(None) => Err(storage("native event kind header unavailable")),
        None => Ok(None),
    }
}
pub(super) fn journal_witness(
    connection: &Connection,
    sequence: u64,
    through: u64,
) -> Result<Option<ObservationEventWitness>, StoreError> {
    let Some(mut value) = witness(connection, sequence, through)? else {
        return Ok(None);
    };
    value.trace_total = super::optional_display_value(super::observation_statistics::trace_total(
        connection, sequence,
    ))?;
    if value.source_unavailable {
        return Ok(Some(value));
    }
    let sql = match value.event_kind.as_str() {
        "model_request_started"
            if value.owner == Some(crate::observation::RequestOwnerKind::Agent) =>
        {
            "SELECT max(c.message_ordinal) FROM request_documents r
             CROSS JOIN json_each(r.request_context_ids) ids
             CROSS JOIN conversation_entries c ON c.message_id=ids.value
             WHERE r.wire_sequence=?1"
        }
        "inbound_turn_adopted" => {
            "SELECT max(c.message_ordinal) FROM conversation_entries e
             CROSS JOIN json_each(e.event_json, '$.message_ids') ids
             CROSS JOIN ledger_entries c ON c.message_id=ids.value
             WHERE e.wire_sequence=?1"
        }
        "context_contribution_emitted" => {
            "SELECT max(c.message_ordinal) FROM conversation_entries e
             CROSS JOIN ledger_entries c ON c.message_id=e.event_json->>'$.message_id'
             WHERE e.wire_sequence=?1"
        }
        _ => return Ok(Some(value)),
    };
    value.canonical_ledger_position = connection
        .query_row_cached(sql, [sequence], |row| row.get(0))
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    Ok(Some(value))
}

macro_rules! witness_columns {
    () => {
        "e.id,e.observation_witness,EXISTS(SELECT 1 FROM unavailable_observations u WHERE u.conversation_id=e.conversation_id AND u.wire_sequence=e.wire_sequence),
            CASE WHEN e.observation_witness IS NULL AND octet_length(e.event_json)<=16384 THEN e.event_json END,
            e.transcript_kind IS NOT NULL AND e.transcript_kind<>'message',
            te.ledger, te.block_index, te.ordinal,
            e.wire_sequence, e.wire_conversation_id, e.event_id, e.attempt_num, e.attempt_id, e.turn_num, e.turn_id, e.event_timestamp"
    };
}
pub(super) use witness_columns;

pub fn witness(
    connection: &Connection,
    sequence: u64,
    through: u64,
) -> Result<Option<ObservationEventWitness>, StoreError> {
    if sequence > through {
        return Err(StoreError::InvalidReference(
            "event outside native read cut".into(),
        ));
    }
    let stored: Option<(Option<Vec<u8>>, bool)> = connection
        .query_row_cached(
            "SELECT e.observation_witness,
                    EXISTS(SELECT 1 FROM unavailable_observations u WHERE u.conversation_id=e.conversation_id AND u.wire_sequence=e.wire_sequence)
             FROM entries e INDEXED BY entries_wire
             WHERE e.conversation_id=rustx_conversation_row() AND e.wire_sequence=?1",
            [sequence],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    let Some((bytes, missing)) = stored else {
        return Ok(None);
    };
    if let Some(bytes) = bytes {
        return decode_witness(&bytes, missing).map(Some);
    }
    let row = connection
        .query_row_cached(
            concat!(
                "SELECT ",
                witness_columns!(),
                " FROM entries e INDEXED BY entries_wire
                  LEFT JOIN tool_events te ON te.conversation_id=e.conversation_id AND te.wire_sequence=e.wire_sequence
                  WHERE e.conversation_id=rustx_conversation_row() AND e.wire_sequence=?1"
            ),
            [sequence],
            WitnessRow::read,
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    row.map(|row| row.materialize(connection))
        .transpose()
        .map(Option::flatten)
}

pub(super) struct WitnessRow {
    position: u64,
    bytes: Option<Vec<u8>>,
    missing: bool,
    inline: Option<String>,
    on_transcript: bool,
    occurrence: Option<rustx_events::types::ToolObservationOccurrence>,
    sequence: u64,
    wire_conv: Option<String>,
    event_id: Option<String>,
    attempt_num: Option<i64>,
    attempt_raw: Option<String>,
    turn_num: Option<i64>,
    turn_raw: Option<String>,
    timestamp: String,
}

impl WitnessRow {
    pub(super) fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            position: row.get(0)?,
            bytes: row.get(1)?,
            missing: row.get(2)?,
            inline: row.get(3)?,
            on_transcript: row.get(4)?,
            occurrence: match row.get(5)? {
                Some(ledger_position) => Some(rustx_events::types::ToolObservationOccurrence {
                    ledger_position,
                    block_index: rustx_transcript::message::types::ContentBlockIndex::new(
                        row.get(6)?,
                    ),
                    tool_ordinal: row.get(7)?,
                }),
                None => None,
            },
            sequence: row.get(8)?,
            wire_conv: row.get(9)?,
            event_id: row.get(10)?,
            attempt_num: row.get(11)?,
            attempt_raw: row.get(12)?,
            turn_num: row.get(13)?,
            turn_raw: row.get(14)?,
            timestamp: row.get(15)?,
        })
    }

    pub(super) fn materialize(
        self,
        connection: &Connection,
    ) -> Result<Option<ObservationEventWitness>, StoreError> {
        let Self {
            position,
            bytes,
            missing,
            inline,
            on_transcript,
            occurrence,
            sequence,
            wire_conv,
            event_id,
            attempt_num,
            attempt_raw,
            turn_num,
            turn_raw,
            timestamp,
        } = self;
        let mut witness = if let Some(bytes) = bytes {
            decode_witness(&bytes, missing)?
        } else if let Some(payload) = inline {
            let conv_key: String = connection
                .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
                .map_err(|error| sqlite_error(&error, error.to_string()))?;
            let mut event = super::event_envelope::decode_envelope(
                &conv_key,
                sequence,
                wire_conv,
                event_id,
                attempt_num,
                attempt_raw,
                turn_num,
                turn_raw,
                &timestamp,
                &payload,
            )?;
            event.tool_occurrence = occurrence;
            let Some(header) = capture(connection, &event, None)? else {
                return Ok(None);
            };
            let mut witness = header.witness;
            witness.source_unavailable |= missing || !header.available;
            if on_transcript {
                witness.transcript_cursor = Some(
                    rustx_transcript::durable::canonical::TranscriptCursor::new(position),
                );
            }
            witness
        } else {
            return Ok(None);
        };
        witness.entry_position = Some(position);
        Ok(Some(witness))
    }
}
pub fn decode_witness(bytes: &[u8], missing: bool) -> Result<ObservationEventWitness, StoreError> {
    let mut witness: ObservationEventWitness = storage::decode(bytes)?;
    witness.source_unavailable |= missing;
    Ok(witness)
}

pub fn page(
    connection: &Connection,
    sequence: u64,
    through: u64,
    path: &[String],
    offset: u64,
    limit: usize,
) -> Result<RequestObservationPage, StoreError> {
    source_at(connection, sequence, through)?.page(path, offset, limit)
}
pub fn read(
    connection: &Connection,
    sequence: u64,
    through: u64,
    path: &[String],
    offset: u64,
    max_bytes: u32,
) -> Result<ObservationValueChunk, StoreError> {
    source_at(connection, sequence, through)?.read(path, offset, max_bytes)
}

#[allow(clippy::too_many_lines)]
fn identity_fields(
    event: &RuntimeEventEnvelope,
    value: &mut serde_json::Value,
) -> Result<(), StoreError> {
    use rustx_events::types::RuntimeEvent as Event;
    let identity = |id: &str| {
        if id.len() <= 256 {
            serde_json::Value::String(id.into())
        } else {
            serde_json::Value::Null
        }
    };
    if let Some(owner) = event.event.model_request_owner() {
        value["owner"] = serde_json::json!({
            "type": crate::observation::RequestOwnerKind::from(owner)
        });
    }
    if let Some(call_id) = event.event.auxiliary_call_id() {
        value["call_id"] = identity(call_id.as_str());
    }
    match &event.event {
        Event::AttemptStarted { attempt_id }
        | Event::AttemptCompleted { attempt_id, .. }
        | Event::AttemptCancelled { attempt_id, .. }
        | Event::AttemptFailed { attempt_id, .. }
        | Event::AttemptTimedOut { attempt_id }
        | Event::AttemptLimitExceeded { attempt_id, .. } => {
            value["attempt_id"] = identity(attempt_id.as_str());
        }
        Event::ModelRequestStarted {
            request_id, model, ..
        } => {
            value["request_id"] = identity(request_id.as_str());
            value["model"] = serde_json::json!(prefix(model));
        }
        Event::ModelRequestCompleted {
            request_id,
            usage,
            generation,
            ..
        }
        | Event::ModelRequestFailed {
            request_id,
            usage,
            generation,
            ..
        } => {
            value["request_id"] = identity(request_id.as_str());
            value["usage"] = crate::observation::bounded::structural_value(usage)
                .ok_or_else(|| storage("usage witness exceeds finite header"))?;
            value["generation"] = crate::observation::bounded::structural_value(generation)
                .ok_or_else(|| storage("generation witness exceeds finite header"))?;
        }
        Event::AuxiliaryCallStarted {
            purpose,
            trigger,
            business_source,
            input,
            semantic_input_fingerprint,
            invocation_fingerprint,
            selected_message_ids,
            ..
        } => {
            value["purpose"] =
                serde_json::to_value(purpose).map_err(|error| storage(error.to_string()))?;
            value["trigger"] =
                serde_json::to_value(trigger).map_err(|error| storage(error.to_string()))?;
            value["business_source"] = serde_json::to_value(business_source)
                .map_err(|error| storage(error.to_string()))?;
            value["input"] =
                serde_json::to_value(input).map_err(|error| storage(error.to_string()))?;
            value["semantic_input_fingerprint"] =
                serde_json::json!(semantic_input_fingerprint.as_str());
            value["invocation_fingerprint"] = serde_json::json!(invocation_fingerprint.as_str());
            value["selected_message_ids"] = serde_json::json!(selected_message_ids);
        }
        Event::AuxiliaryCallSettled {
            outcome,
            request_evidence,
            ..
        } => {
            value["request_evidence"] = serde_json::to_value(request_evidence)
                .map_err(|error| storage(error.to_string()))?;
            value["outcome"] =
                serde_json::to_value(outcome).map_err(|error| storage(error.to_string()))?;
        }
        Event::ToolCallRequested {
            tool_call_id,
            tool_id,
        }
        | Event::ToolExecutionStarted {
            tool_call_id,
            tool_id,
        }
        | Event::ToolExecutionCompleted {
            tool_call_id,
            tool_id,
            ..
        }
        | Event::ToolExecutionFailed {
            tool_call_id,
            tool_id,
            ..
        }
        | Event::ToolExecutionProgress {
            tool_call_id,
            tool_id,
            ..
        } => {
            value["tool_call_id"] = identity(tool_call_id.as_str());
            value["tool_id"] = identity(tool_id.as_str());
        }
        Event::AssistantMessageCommitted { message_id, .. }
        | Event::ToolMessageCommitted { message_id, .. } => {
            value["message_id"] = identity(message_id.as_str());
        }
        Event::ContextContributionEmitted {
            producer,
            request_id,
            message_id,
            emission,
            logical_step_origin,
        } => {
            value["producer"] = rustx_observation::bounded::bounded_bytes(producer, 1024)
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or(serde_json::Value::Null);
            value["request_id"] = identity(request_id.as_str());
            value["message_id"] = identity(message_id.as_str());
            value["logical_step_origin"] = serde_json::json!(logical_step_origin);
            value["emission"] = rustx_observation::bounded::bounded_bytes(emission, 2048)
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or(serde_json::Value::Null);
        }
        Event::Goal { fact } => {
            value["fact"] = rustx_observation::bounded::bounded_bytes(fact, 2048)
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or(serde_json::Value::Null);
        }
        _ => {}
    }
    Ok(())
}

fn indexed_root_previews(
    source: &inline::Source,
    value: &mut serde_json::Map<String, serde_json::Value>,
    fields: &mut Vec<ObservationEventField>,
    terminal: Option<&str>,
) -> Result<Option<ObservationEventField>, StoreError> {
    let mut inline = None;
    #[cfg(any(test, feature = "test-hooks"))]
    PREVIEW_WORK.with(|work| {
        let (calls, pages) = work.get();
        work.set((calls, pages + 1));
    });
    let root = source.page(&["event".into()], 0, 32)?;
    for field in root.fields {
        let Some(key) = field.path.last().filter(|key| !key.starts_with('@')) else {
            continue;
        };
        let key = key.as_str();
        let (preview, trimmed) = semantic_preview(field.value);
        if field.deferred || trimmed || Some(key) == terminal {
            let extent = ObservationEventField {
                path: field.path.clone(),
                encoded_bytes: field.encoded_bytes,
                children: field.children_total,
            };
            if field.deferred || trimmed {
                fields.push(extent);
            } else {
                inline = Some(extent);
            }
        }
        if matches!(key, "tool_call_id" | "tool_id" | "checkpoint_id")
            && (field.deferred || trimmed)
        {
            continue;
        }
        value.insert(key.into(), preview);
    }
    Ok(inline)
}

fn indexed_field_previews(
    source: &inline::Source,
    value: &mut serde_json::Map<String, serde_json::Value>,
    fields: &mut Vec<ObservationEventField>,
    selected: Option<&[&str]>,
) -> Result<(), StoreError> {
    for path in paths(selected) {
        #[cfg(any(test, feature = "test-hooks"))]
        PREVIEW_WORK.with(|work| {
            let (calls, pages) = work.get();
            work.set((calls + 1, pages));
        });
        let Ok((start, end, children, bytes)) = source.field(&path) else {
            continue;
        };
        let decoded: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string()))?;
        let encoded_bytes = end - start;
        let (decoded, trimmed) = semantic_preview(decoded);
        let exact = encoded_bytes == bytes.len() as u64 && !trimmed;
        if !exact && !fields.iter().any(|field| field.path == path) {
            fields.push(ObservationEventField {
                path: path.clone(),
                encoded_bytes,
                children,
            });
        }
        if path.last().is_some_and(|field| {
            matches!(field.as_str(), "tool_call_id" | "tool_id" | "checkpoint_id")
        }) && (!exact || decoded.as_str().is_some_and(|id| id.len() > 256))
        {
            continue;
        }
        insert(value, &path[1..], decoded);
    }
    Ok(())
}

#[cfg(test)]
mod native_kind_tests {
    use super::*;
    use rustx_events::types::RuntimeEvent;
    use strum::VariantNames;

    #[test]
    fn static_event_names_match_every_native_schema_tag() {
        let schema = serde_json::to_value(schemars::schema_for!(RuntimeEvent)).unwrap();
        let tags: Vec<_> = schema["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .map(|variant| variant["properties"]["type"]["const"].as_str().unwrap())
            .collect();
        assert_eq!(tags.as_slice(), RuntimeEvent::VARIANTS);

        let event = RuntimeEvent::AttemptStarted {
            attempt_id: rustx_identity::AttemptId::new("attempt-test"),
        };
        assert_eq!(
            native_kind(&event),
            serde_json::to_value(&event).unwrap()["type"]
        );
    }
}

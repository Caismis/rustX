//! Single owner for Format 6 envelope encoding/decoding and side-table event indexing.
//!
//! `entries` stores only the serialized `RuntimeEvent` payload in `event_json`;
//! envelope metadata lives in plain typed columns (with canonical `event_id`,
//! `wire_conversation_id`, `attempt_id`, and `turn_id` omitted as `NULL` and
//! reconstructed on read).
use chrono::{DateTime, Utc};
use rusqlite::{Connection, Row, params};
use rustx_events::runtime::subagent::AgentActivationOrigin;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{AttemptId, ConversationId, EventId, TurnId};
use rustx_model::auxiliary::AuxiliaryBusinessSource;
use rustx_model::snapshot::ModelRequestOwner;
use rustx_transcript::runtime::workflow::WorkflowRunOrigin;
use rustx_transcript::tools::invocation::{InvocationFact, NativeInvocationFact};
use rustx_transcript::tools::types::ToolInvocationId;

use super::{StoreError, decode, encode, sqlite_error, storage};
use crate::sqlite::statements::FixedStatements;

/// Stable `event_refs.scope_kind` discriminants.
pub(crate) mod ref_scope {
    pub const REQUEST_ID: i64 = 1;
    pub const MESSAGE_ID: i64 = 2;
    pub const PRIMARY_AGENT_REQUEST: i64 = 3;
    pub const CONTEXT_READING: i64 = 4;
    pub const COMPACTION_OPERATION: i64 = 5;
    pub const AUXILIARY_COMPACTION_OP: i64 = 6;
    pub const EXECUTION_ID: i64 = 7;
    pub const SUBAGENT_ID: i64 = 8;
    pub const WORKFLOW_RUN_ID: i64 = 9;
    pub const WORKFLOW_NODE_RUN: i64 = 10;
    pub const WORKFLOW_NODE_INSTANCE: i64 = 11;
    pub const WORKFLOW_AGENT_NODE: i64 = 12;
    pub const INTERACTION_ID: i64 = 13;
    pub const AUXILIARY_CALL_ID: i64 = 14;
    pub const AUXILIARY_AUDIT: i64 = 15;
    pub const NON_CANONICAL_ATTEMPT: i64 = 16;
    pub const COMPACTION_GENERATION: i64 = 17;
    pub const WORKFLOW_COORDINATES: i64 = 18;
    pub const STEP: i64 = 19;
}

/// Column order matches [`decode_row`] starting at `offset`:
/// 0: `wire_sequence`
/// 1: `wire_conversation_id` (NULL when canonical)
/// 2: `event_id` (NULL when canonical)
/// 3: `attempt_num`
/// 4: `attempt_id`
/// 5: `turn_num`
/// 6: `turn_id`
/// 7: `event_timestamp`
/// 8: `event_json` (payload-only `RuntimeEvent`)
#[must_use]
pub(crate) fn prefixed_envelope_columns(alias: &str) -> String {
    format!(
        "{alias}.wire_sequence,{alias}.wire_conversation_id,{alias}.event_id,{alias}.attempt_num,{alias}.attempt_id,{alias}.turn_num,{alias}.turn_id,{alias}.event_timestamp,{alias}.event_json"
    )
}

#[must_use]
pub(crate) fn canonical_event_id(conversation_key: &str, sequence: u64) -> String {
    format!("{conversation_key}-event-{sequence}")
}

#[must_use]
pub(crate) fn parse_canonical_event_sequence(conversation_key: &str, event_id: &str) -> Option<u64> {
    let tail = event_id
        .strip_prefix(conversation_key)?
        .strip_prefix("-event-")?;
    if tail.is_empty() || !tail.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if tail.len() > 1 && tail.starts_with('0') {
        return None;
    }
    tail.parse::<u64>().ok().filter(|seq| *seq > 0)
}

/// Returns `Ok(None)` when `event_id` is the canonical `{conversation}-event-{sequence}`
/// identity, `Ok(Some(raw))` for valid non-canonical aliases, and `Err` for reserved
/// canonical identities belonging to any other sequence (including `0` and overflow).
pub(crate) fn validate_event_id_override<'a>(
    conversation_key: &str,
    sequence: u64,
    event_id: &'a EventId,
) -> Result<Option<&'a str>, StoreError> {
    let raw = event_id.as_str();
    if let Some(tail) = raw
        .strip_prefix(conversation_key)
        .and_then(|rest| rest.strip_prefix("-event-"))
    {
        let reserved = tail == "0"
            || (tail.as_bytes().first().is_some_and(|b| matches!(b, b'1'..=b'9'))
                && tail.bytes().all(|b| b.is_ascii_digit()));
        if reserved {
            let expected_len = conversation_key.len() + 7 + digit_len(sequence);
            if raw.len() == expected_len
                && parse_canonical_event_sequence(conversation_key, raw) == Some(sequence)
            {
                return Ok(None);
            }
            return Err(storage(format!(
                "insert runtime event: reserved event identity {raw}"
            )));
        }
    }
    Ok(Some(raw))
}

#[cfg(test)]
#[must_use]
pub(crate) fn event_id_override<'a>(
    conversation_key: &str,
    sequence: u64,
    event_id: &'a EventId,
) -> Option<&'a str> {
    validate_event_id_override(conversation_key, sequence, event_id).expect("valid event identity")
}

#[must_use]
pub(crate) fn wire_conversation_override<'a>(
    conversation_key: &str,
    event_conversation: &'a ConversationId,
) -> Option<&'a str> {
    let raw = event_conversation.as_str();
    (raw != conversation_key).then_some(raw)
}

#[must_use]
pub(crate) fn parse_attempt_key<'a>(
    conversation_key: &str,
    attempt_id: Option<&'a AttemptId>,
) -> (Option<i64>, Option<&'a str>) {
    let Some(attempt_id) = attempt_id else {
        return (None, None);
    };
    let raw = attempt_id.as_str();
    if let Some(num) = raw
        .strip_prefix(conversation_key)
        .and_then(|tail| tail.strip_prefix("-attempt-"))
        .and_then(parse_canonical_i64)
    {
        (Some(num), None)
    } else {
        (None, Some(raw))
    }
}

#[must_use]
pub(crate) fn parse_turn_key(turn_id: Option<&TurnId>) -> (Option<i64>, Option<&str>) {
    let Some(turn_id) = turn_id else {
        return (None, None);
    };
    let raw = turn_id.as_str();
    if let Some(num) = parse_canonical_i64(raw) {
        (Some(num), None)
    } else {
        (None, Some(raw))
    }
}

fn parse_canonical_i64(tail: &str) -> Option<i64> {
    let num = tail.parse::<i64>().ok()?;
    (num.to_string() == tail).then_some(num)
}

fn digit_len(mut n: u64) -> usize {
    let mut len = 1;
    while n >= 10 {
        n /= 10;
        len += 1;
    }
    len
}

/// Stable text key for `turn_prompts`, `tool_call_refs`, and `event_refs(STEP)`.
/// Distinct prefixes guarantee `NULL`, canonical integer, and arbitrary text never collide.
#[must_use]
pub(crate) fn key_text(num: Option<i64>, raw: Option<&str>) -> String {
    match (num, raw) {
        (Some(n), _) => format!("n:{n}"),
        (None, Some(s)) => format!("t:{s}"),
        (None, None) => String::new(),
    }
}

#[must_use]
pub(crate) fn attempt_key_text(conversation_key: &str, attempt_id: Option<&AttemptId>) -> String {
    let (num, raw) = parse_attempt_key(conversation_key, attempt_id);
    key_text(num, raw)
}

#[must_use]
pub(crate) fn turn_key_text(turn_id: Option<&TurnId>) -> String {
    let (num, raw) = parse_turn_key(turn_id);
    key_text(num, raw)
}

/// Length-prefixed encoding of `(attempt_key, turn_key)` — injective over all UTF-8 pairs.
#[must_use]
pub(crate) fn step_ref_key(attempt_key: &str, turn_key: &str) -> String {
    format!("{}:{attempt_key}{turn_key}", attempt_key.len())
}

#[must_use]
pub(crate) fn reconstruct_attempt_id(
    wire_conv: &str,
    attempt_num: Option<i64>,
    attempt_raw: Option<String>,
) -> Option<AttemptId> {
    match (attempt_raw, attempt_num) {
        (Some(raw), _) => Some(AttemptId::new(raw)),
        (None, Some(num)) => Some(AttemptId::new(format!("{wire_conv}-attempt-{num}"))),
        (None, None) => None,
    }
}

#[must_use]
pub(crate) fn reconstruct_turn_id(turn_num: Option<i64>, turn_raw: Option<String>) -> Option<TurnId> {
    match (turn_raw, turn_num) {
        (Some(raw), _) => Some(TurnId::new(raw)),
        (None, Some(num)) => Some(TurnId::new(num.to_string())),
        (None, None) => None,
    }
}

pub(crate) fn encode_payload(event: &RuntimeEvent) -> Result<String, StoreError> {
    encode(event, "runtime event payload")
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn decode_envelope(
    conversation_key: &str,
    sequence: u64,
    wire_conversation_override: Option<String>,
    event_id_override: Option<String>,
    attempt_num: Option<i64>,
    attempt_raw: Option<String>,
    turn_num: Option<i64>,
    turn_raw: Option<String>,
    timestamp_rfc3339: &str,
    payload_json: &str,
) -> Result<RuntimeEventEnvelope, StoreError> {
    let wire_conv = wire_conversation_override.unwrap_or_else(|| conversation_key.to_owned());
    let event_id =
        EventId::new(event_id_override.unwrap_or_else(|| canonical_event_id(&wire_conv, sequence)));
    let attempt_id = reconstruct_attempt_id(&wire_conv, attempt_num, attempt_raw);
    let turn_id = reconstruct_turn_id(turn_num, turn_raw);
    let timestamp = DateTime::parse_from_rfc3339(timestamp_rfc3339)
        .map_err(|error| storage(format!("invalid event timestamp: {error}")))?
        .with_timezone(&Utc);
    let event: RuntimeEvent = decode(payload_json, "runtime event payload")?;
    Ok(RuntimeEventEnvelope {
        event_id,
        sequence,
        tool_occurrence: None,
        observation: None,
        conversation_id: ConversationId::new(wire_conv),
        attempt_id,
        turn_id,
        timestamp,
        event,
    })
}

pub(crate) fn decode_row(
    row: &Row<'_>,
    offset: usize,
    conversation_key: &str,
) -> Result<RuntimeEventEnvelope, StoreError> {
    let map = |e: rusqlite::Error| sqlite_error(&e, e.to_string());
    let sequence: u64 = row.get(offset).map_err(map)?;
    let wire_conv: Option<String> = row.get(offset + 1).map_err(map)?;
    let event_id: Option<String> = row.get(offset + 2).map_err(map)?;
    let attempt_num: Option<i64> = row.get(offset + 3).map_err(map)?;
    let attempt_raw: Option<String> = row.get(offset + 4).map_err(map)?;
    let turn_num: Option<i64> = row.get(offset + 5).map_err(map)?;
    let turn_raw: Option<String> = row.get(offset + 6).map_err(map)?;
    let timestamp: String = row.get(offset + 7).map_err(map)?;
    let payload_json: String = row.get(offset + 8).map_err(map)?;
    decode_envelope(
        conversation_key,
        sequence,
        wire_conv,
        event_id,
        attempt_num,
        attempt_raw,
        turn_num,
        turn_raw,
        &timestamp,
        &payload_json,
    )
}

/// Encodes `WorkflowRunId` coordinates matching the historical 4-column index lookup.
pub(crate) fn workflow_coordinates_key(
    conversation_id: &str,
    origin_type: &str,
    origin_id: &str,
    invocation: u64,
) -> String {
    format!(
        "{}:{}{}:{}{}:{invocation}",
        conversation_id.len(),
        conversation_id,
        origin_type.len(),
        origin_type,
        origin_id
    )
}

fn workflow_origin_parts(origin: &WorkflowRunOrigin) -> (&'static str, &str) {
    match origin {
        WorkflowRunOrigin::Tool { attempt_id, .. } => ("tool", attempt_id.as_str()),
        WorkflowRunOrigin::Programmatic { attempt_id, .. } => ("programmatic", attempt_id.as_str()),
        WorkflowRunOrigin::Scheduled { start_id } => ("scheduled", start_id.as_str()),
    }
}

fn flush_refs(
    connection: &Connection,
    conv_row: i64,
    seq: i64,
    refs: &[(i64, String, i64)],
) -> Result<(), StoreError> {
    use rusqlite::types::Value;
    if refs.is_empty() {
        return Ok(());
    }
    let sql = match refs.len() {
        1 => "INSERT INTO event_refs(conversation_id,scope_kind,ref_key,kind_code,wire_sequence) VALUES(?1,?3,?4,?5,?2)",
        2 => "INSERT INTO event_refs(conversation_id,scope_kind,ref_key,kind_code,wire_sequence) VALUES(?1,?3,?4,?5,?2),(?1,?6,?7,?8,?2)",
        3 => "INSERT INTO event_refs(conversation_id,scope_kind,ref_key,kind_code,wire_sequence) VALUES(?1,?3,?4,?5,?2),(?1,?6,?7,?8,?2),(?1,?9,?10,?11,?2)",
        4 => "INSERT INTO event_refs(conversation_id,scope_kind,ref_key,kind_code,wire_sequence) VALUES(?1,?3,?4,?5,?2),(?1,?6,?7,?8,?2),(?1,?9,?10,?11,?2),(?1,?12,?13,?14,?2)",
        _ => {
            for (scope, key, code) in refs {
                connection
                    .execute_cached(
                        "INSERT INTO event_refs(conversation_id,scope_kind,ref_key,kind_code,wire_sequence) VALUES(?1,?2,?3,?4,?5)",
                        params![conv_row, scope, key, code, seq],
                    )
                    .map_err(|error| sqlite_error(&error, format!("insert event_refs: {error}")))?;
            }
            return Ok(());
        }
    };
    let mut values = Vec::with_capacity(2 + refs.len() * 3);
    values.push(Value::Integer(conv_row));
    values.push(Value::Integer(seq));
    for (scope, key, code) in refs {
        values.push(Value::Integer(*scope));
        values.push(Value::Text(key.clone()));
        values.push(Value::Integer(*code));
    }
    connection
        .prepare_cached(sql)
        .and_then(|mut stmt| stmt.execute(rusqlite::params_from_iter(values)))
        .map_err(|error| sqlite_error(&error, format!("insert event_refs: {error}")))?;
    Ok(())
}

fn json_key<T: serde::Serialize>(value: &T) -> Result<String, StoreError> {
    serde_json::to_string(value).map_err(|error| storage(error.to_string()))
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn index_event_side_tables(
    connection: &Connection,
    conv_row: i64,
    event: &RuntimeEventEnvelope,
    kind_code: i64,
    seq: i64,
    attempt_num: Option<i64>,
    attempt_raw: Option<&str>,
    turn_num: Option<i64>,
    turn_raw: Option<&str>,
    prompt: Option<u64>,
) -> Result<(), StoreError> {
    let has_attempt = attempt_num.is_some() || attempt_raw.is_some();
    let has_turn = turn_num.is_some() || turn_raw.is_some();
    let attempt_key = key_text(attempt_num, attempt_raw);
    let turn_key = key_text(turn_num, turn_raw);
    let mut refs: Vec<(i64, String, i64)> = Vec::with_capacity(4);
    let mut put_ref = |scope: i64, ref_key: &str, code: i64| {
        refs.push((scope, ref_key.to_owned(), code));
    };
    if let Some(raw) = attempt_raw {
        put_ref(ref_scope::NON_CANONICAL_ATTEMPT, raw, kind_code);
    }
    if has_attempt && has_turn {
        let step_key = step_ref_key(&attempt_key, &turn_key);
        put_ref(ref_scope::STEP, &step_key, kind_code);
    }
    if let Some(prompt_ordinal) = prompt {
        connection
            .execute_cached(
                "INSERT INTO turn_prompts(conversation_id,attempt_key,wire_sequence,prompt_ordinal)
                 VALUES(?1,?2,?3,?4)",
                params![conv_row, attempt_key, seq, prompt_ordinal],
            )
            .map_err(|error| sqlite_error(&error, format!("insert turn_prompts: {error}")))?;
    }

    let put_tool_call_ref = |call_id: &str| -> Result<(), StoreError> {
        connection
            .execute_cached(
                "INSERT INTO tool_call_refs(conversation_id,call_id,attempt_key,turn_key,kind_code,wire_sequence)
                 VALUES(?1,?2,?3,?4,?5,?6)",
                params![conv_row, call_id, attempt_key, turn_key, kind_code, seq],
            )
            .map_err(|error| sqlite_error(&error, format!("insert tool_call_refs: {error}")))?;
        Ok(())
    };

    match &event.event {
        RuntimeEvent::ModelRequestStarted {
            owner, request_id, ..
        } => {
            put_ref(ref_scope::REQUEST_ID, request_id.as_str(), kind_code);
            match owner {
                ModelRequestOwner::Agent { .. } => {
                    put_ref(ref_scope::PRIMARY_AGENT_REQUEST, "", kind_code);
                }
                ModelRequestOwner::Auxiliary { call_id, .. } => {
                    put_ref(ref_scope::AUXILIARY_CALL_ID, call_id.as_str(), kind_code);
                    put_ref(ref_scope::AUXILIARY_AUDIT, "", 0);
                }
            }
        }
        RuntimeEvent::ModelRequestCompleted {
            owner,
            request_id,
            usage,
            ..
        }
        | RuntimeEvent::ModelRequestFailed {
            owner,
            request_id,
            usage,
            ..
        } => {
            put_ref(ref_scope::REQUEST_ID, request_id.as_str(), kind_code);
            match owner {
                ModelRequestOwner::Agent { .. } => {
                    put_ref(ref_scope::PRIMARY_AGENT_REQUEST, "", kind_code);
                    if usage.as_ref().and_then(|u| u.input_tokens).is_some() {
                        put_ref(ref_scope::CONTEXT_READING, "", kind_code);
                    }
                }
                ModelRequestOwner::Auxiliary { call_id, .. } => {
                    put_ref(ref_scope::AUXILIARY_CALL_ID, call_id.as_str(), kind_code);
                    put_ref(ref_scope::AUXILIARY_AUDIT, "", 0);
                }
            }
        }
        RuntimeEvent::ContextContributionEmitted {
            request_id,
            message_id,
            ..
        } => {
            put_ref(ref_scope::REQUEST_ID, request_id.as_str(), kind_code);
            put_ref(ref_scope::MESSAGE_ID, message_id.as_str(), kind_code);
        }
        RuntimeEvent::AssistantMessageCommitted { message_id, .. } => {
            put_ref(ref_scope::MESSAGE_ID, message_id.as_str(), kind_code);
        }
        RuntimeEvent::ToolMessageCommitted {
            message_id,
            tool_call_id,
            ..
        } => {
            put_ref(ref_scope::MESSAGE_ID, message_id.as_str(), kind_code);
            put_tool_call_ref(tool_call_id.as_str())?;
        }
        RuntimeEvent::ToolCallRequested { tool_call_id, .. }
        | RuntimeEvent::ToolExecutionStarted { tool_call_id, .. }
        | RuntimeEvent::ToolExecutionDeadlineFired { tool_call_id, .. }
        | RuntimeEvent::ToolExecutionCancellationRequested { tool_call_id, .. }
        | RuntimeEvent::ToolExecutionSettlementObserved { tool_call_id, .. }
        | RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. }
        | RuntimeEvent::ToolExecutionFailed { tool_call_id, .. } => {
            put_tool_call_ref(tool_call_id.as_str())?;
        }
        RuntimeEvent::ToolExecutionSettlementControlFailed { tool_call_id, .. } => {
            put_tool_call_ref(tool_call_id.as_str())?;
            if let Some(occurrence) = &event.tool_occurrence {
                connection
                    .execute_cached(
                        "INSERT INTO programmatic_controls(conversation_id,ledger,block_index,wire_sequence)
                         VALUES(?1,?2,?3,?4)",
                        params![conv_row, occurrence.ledger_position, occurrence.block_index.get(), seq],
                    )
                    .map_err(|error| sqlite_error(&error, format!("insert programmatic_controls: {error}")))?;
            }
        }
        RuntimeEvent::ToolExecutionProgress {
            tool_call_id,
            execution_id,
            ..
        } => {
            put_tool_call_ref(tool_call_id.as_str())?;
            if let Some(exec_id) = execution_id {
                put_ref(ref_scope::EXECUTION_ID, exec_id.as_str(), kind_code);
            }
        }
        RuntimeEvent::NativeToolInvocation {
            invocation_id:
                ToolInvocationId::Programmatic {
                    parent,
                    child_sequence,
                    ..
                },
            fact,
            ..
        } => {
            let fact_kind = match fact {
                NativeInvocationFact::Prepared { .. } => Some("prepared"),
                NativeInvocationFact::Started => Some("started"),
                NativeInvocationFact::Completed { .. } => Some("completed"),
                NativeInvocationFact::Lifecycle {
                    fact: InvocationFact::SettlementControlFailed { .. },
                } => Some("settlement_control_failed"),
                _ => None,
            };
            connection
                .execute_cached(
                    "INSERT INTO programmatic_events(conversation_id,parent_message_id,parent_block_index,wire_sequence,child_seq,fact_kind)
                     VALUES(?1,?2,?3,?4,?5,?6)",
                    params![
                        conv_row,
                        parent.assistant_message_id.as_str(),
                        parent.block_index.get(),
                        seq,
                        child_sequence,
                        fact_kind
                    ],
                )
                .map_err(|error| sqlite_error(&error, format!("insert programmatic_events: {error}")))?;
        }
        RuntimeEvent::AuxiliaryCallStarted {
            call_id,
            business_source,
            ..
        } => {
            put_ref(ref_scope::AUXILIARY_CALL_ID, call_id.as_str(), kind_code);
            put_ref(ref_scope::AUXILIARY_AUDIT, "", 0);
            match business_source {
                AuxiliaryBusinessSource::Submission { identity } => {
                    connection
                        .execute_cached(
                            "INSERT INTO auxiliary_submissions(conversation_id,correlation,wire_sequence)
                             VALUES(?1,?2,?3)",
                            params![conv_row, identity.correlation.as_str(), seq],
                        )
                        .map_err(|error| {
                            sqlite_error(&error, format!("insert auxiliary_submissions: {error}"))
                        })?;
                }
                AuxiliaryBusinessSource::Compaction { operation_id, .. } => {
                    put_ref(
                        ref_scope::AUXILIARY_COMPACTION_OP,
                        operation_id.as_str(),
                        kind_code,
                    );
                }
                _ => {}
            }
        }
        RuntimeEvent::AuxiliaryCallSettled { call_id, .. } => {
            put_ref(ref_scope::AUXILIARY_CALL_ID, call_id.as_str(), kind_code);
            put_ref(ref_scope::AUXILIARY_AUDIT, "", 0);
        }
        RuntimeEvent::AuxiliaryRetryScheduled {
            call_id,
            request_id,
            ..
        } => {
            put_ref(ref_scope::AUXILIARY_CALL_ID, call_id.as_str(), kind_code);
            put_ref(ref_scope::REQUEST_ID, request_id.as_str(), kind_code);
            put_ref(ref_scope::AUXILIARY_AUDIT, "", 0);
        }
        RuntimeEvent::CompactionStarted { operation_id, .. }
        | RuntimeEvent::CompactionChunkAccepted { operation_id, .. }
        | RuntimeEvent::CompactionSkipped { operation_id }
        | RuntimeEvent::CompactionCancelled { operation_id }
        | RuntimeEvent::CompactionFailed { operation_id, .. } => {
            put_ref(ref_scope::COMPACTION_OPERATION, operation_id.as_str(), kind_code);
        }
        RuntimeEvent::CompactionOperationUpdated { status } => {
            put_ref(
                ref_scope::COMPACTION_OPERATION,
                status.operation_id.as_str(),
                kind_code,
            );
            put_ref(
                ref_scope::COMPACTION_GENERATION,
                &status.admission_generation.to_string(),
                kind_code,
            );
        }
        RuntimeEvent::CompactionCompleted {
            operation_id,
            checkpoint_id,
            activation_id,
            generation,
            ..
        } => {
            put_ref(ref_scope::COMPACTION_OPERATION, operation_id.as_str(), kind_code);
            put_ref(ref_scope::CONTEXT_READING, "", kind_code);
            connection
                .execute_cached(
                    "INSERT INTO compaction_completions(conversation_id,wire_sequence,completion_conv_id,activation_id,checkpoint_id,generation)
                     VALUES(?1,?2,?3,?4,?5,?6)",
                    params![
                        conv_row,
                        seq,
                        event.conversation_id.as_str(),
                        activation_id.0,
                        checkpoint_id.as_str(),
                        generation
                    ],
                )
                .map_err(|error| {
                    sqlite_error(&error, format!("insert compaction_completions: {error}"))
                })?;
        }
        RuntimeEvent::BackgroundExecutionCommitted {
            execution_id,
            job_id,
            ..
        } => {
            put_ref(ref_scope::EXECUTION_ID, execution_id.as_str(), kind_code);
            connection
                .execute_cached(
                    "INSERT INTO background_jobs(job_id,conversation_id,wire_sequence)
                     VALUES(?1,?2,?3)",
                    params![job_id.get(), conv_row, seq],
                )
                .map_err(|error| sqlite_error(&error, format!("insert background_jobs: {error}")))?;
        }
        RuntimeEvent::BackgroundTerminalPublished {
            execution_id,
            message_id,
            ..
        } => {
            put_ref(ref_scope::EXECUTION_ID, execution_id.as_str(), kind_code);
            put_ref(ref_scope::MESSAGE_ID, message_id.as_str(), kind_code);
        }
        RuntimeEvent::SubagentOwnershipCommitted {
            subagent_id,
            origin,
            ..
        } => {
            put_ref(ref_scope::SUBAGENT_ID, subagent_id.as_str(), kind_code);
            if let AgentActivationOrigin::Workflow { node_id } = origin {
                put_ref(
                    ref_scope::WORKFLOW_AGENT_NODE,
                    &json_key(node_id)?,
                    kind_code,
                );
            }
        }
        RuntimeEvent::AgentActivationAdmission { origin, .. } => {
            if let AgentActivationOrigin::Workflow { node_id } = origin {
                put_ref(
                    ref_scope::WORKFLOW_AGENT_NODE,
                    &json_key(node_id)?,
                    kind_code,
                );
            }
        }
        RuntimeEvent::SubagentTerminalPublished {
            subagent_id,
            message_id,
            ..
        } => {
            put_ref(ref_scope::SUBAGENT_ID, subagent_id.as_str(), kind_code);
            put_ref(ref_scope::MESSAGE_ID, message_id.as_str(), kind_code);
        }
        RuntimeEvent::SubagentPhysicalSettlementProven { subagent_id, .. }
        | RuntimeEvent::SubagentTerminalSettled { subagent_id, .. } => {
            put_ref(ref_scope::SUBAGENT_ID, subagent_id.as_str(), kind_code);
        }
        RuntimeEvent::WorkflowStarted {
            run_id,
            tool_call_id,
            ..
        } => {
            put_ref(ref_scope::WORKFLOW_RUN_ID, &json_key(run_id)?, kind_code);
            let (origin_type, origin_id) = workflow_origin_parts(&run_id.origin);
            let coords = workflow_coordinates_key(
                run_id.conversation_id.as_str(),
                origin_type,
                origin_id,
                run_id.invocation,
            );
            put_ref(ref_scope::WORKFLOW_COORDINATES, &coords, kind_code);
            if let Some(call_id) = tool_call_id {
                put_tool_call_ref(call_id.as_str())?;
            }
        }
        RuntimeEvent::WorkflowCompleted { run_id, .. }
        | RuntimeEvent::WorkflowFailed { run_id, .. }
        | RuntimeEvent::WorkflowCancelled { run_id, .. } => {
            put_ref(ref_scope::WORKFLOW_RUN_ID, &json_key(run_id)?, kind_code);
        }
        RuntimeEvent::WorkflowBlockStarted { instance }
        | RuntimeEvent::WorkflowBlockSettled { instance, .. } => {
            put_ref(
                ref_scope::WORKFLOW_NODE_INSTANCE,
                &json_key(instance)?,
                kind_code,
            );
        }
        RuntimeEvent::WorkflowNodeStarted { instance }
        | RuntimeEvent::WorkflowNodeInputRecorded { instance, .. }
        | RuntimeEvent::WorkflowNodeOutputRecorded { instance, .. }
        | RuntimeEvent::WorkflowNodeSettled { instance, .. } => {
            put_ref(
                ref_scope::WORKFLOW_NODE_RUN,
                &json_key(&instance.block.run)?,
                kind_code,
            );
            put_ref(
                ref_scope::WORKFLOW_NODE_INSTANCE,
                &json_key(instance)?,
                kind_code,
            );
        }
        RuntimeEvent::WorkflowNodeWaiting {
            instance,
            auxiliary_call_id,
            ..
        } => {
            put_ref(
                ref_scope::WORKFLOW_NODE_RUN,
                &json_key(&instance.block.run)?,
                kind_code,
            );
            put_ref(
                ref_scope::WORKFLOW_NODE_INSTANCE,
                &json_key(instance)?,
                kind_code,
            );
            if let Some(call_id) = auxiliary_call_id {
                put_ref(ref_scope::AUXILIARY_CALL_ID, call_id.as_str(), kind_code);
            }
        }
        RuntimeEvent::WorkflowAgentAdmitted {
            run_id,
            node_id,
            subagent_id,
            ..
        }
        | RuntimeEvent::WorkflowAgentOutputCommitted {
            run_id,
            node_id,
            subagent_id,
            ..
        } => {
            put_ref(ref_scope::WORKFLOW_RUN_ID, &json_key(run_id)?, kind_code);
            put_ref(ref_scope::SUBAGENT_ID, subagent_id.as_str(), kind_code);
            put_ref(
                ref_scope::WORKFLOW_AGENT_NODE,
                &json_key(node_id)?,
                kind_code,
            );
        }
        RuntimeEvent::WorkflowBranchSelected {
            run_id, node_id, ..
        } => {
            put_ref(ref_scope::WORKFLOW_RUN_ID, &json_key(run_id)?, kind_code);
            put_ref(
                ref_scope::WORKFLOW_AGENT_NODE,
                &json_key(node_id)?,
                kind_code,
            );
        }
        RuntimeEvent::InteractionRequested { interaction_id, .. }
        | RuntimeEvent::InteractionSettled { interaction_id, .. } => {
            put_ref(ref_scope::INTERACTION_ID, interaction_id.as_str(), kind_code);
        }
        RuntimeEvent::HookRunStarted { .. }
        | RuntimeEvent::HookStopBoundary { .. }
        | RuntimeEvent::HookRunSettled { .. }
        | RuntimeEvent::Goal { .. }
        | RuntimeEvent::AttemptStarted { .. }
        | RuntimeEvent::AttemptCompleted { .. }
        | RuntimeEvent::AttemptCancelled { .. }
        | RuntimeEvent::AttemptTimedOut { .. }
        | RuntimeEvent::AttemptLimitExceeded { .. }
        | RuntimeEvent::AttemptFailed { .. }
        | RuntimeEvent::TurnStarted
        | RuntimeEvent::TurnCompleted
        | RuntimeEvent::ModelRetryScheduled { .. }
        | RuntimeEvent::InboundTurnAdopted { .. }
        | RuntimeEvent::NativeToolInvocation { .. }
        | RuntimeEvent::WorkflowLoopIterationAdmitted { .. }
        | RuntimeEvent::WorkflowLoopIterationSettled { .. }
        | RuntimeEvent::WorkflowLoopExited { .. }
        | RuntimeEvent::WorkflowDeliveryCommitted { .. }
        | RuntimeEvent::ConfigurationApplied { .. } => {}
    }
    flush_refs(connection, conv_row, seq, &refs)
}

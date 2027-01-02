//! Short, bounded source reads for the Context Engine. No persistent derived cache.
use super::{
    Connection, OptionalExtension, StoreError, decode, nonnegative, params, seq_to_i64, storage,
};
use crate::sqlite::statements::FixedStatements;
use rustx_events::types::RuntimeEventEnvelope;
use rustx_identity::{ConversationId, MessageId};
use rustx_model::context::checkpoint::CanonicalDependency;
use rustx_model::projected::CanonicalMessageRef;
use rustx_transcript::durable::canonical::TranscriptCursor;
use rustx_transcript::message::types::MessageBlock;
use {
    crate::context_resources::{ResourceLimits, ResourcePage, bound},
    rustx_model::context::resources::{JournalFrontier, LedgerFrontier, ResourceReadCut},
};

pub(super) fn cut(
    connection: &Connection,
    conversation: &ConversationId,
) -> Result<ResourceReadCut, StoreError> {
    let (reading, _) = super::reading::read_cut(connection, conversation)?;
    let activation = super::projection::latest_activation(connection)?;
    Ok(ResourceReadCut {
        projection_activation: rustx_model::context::checkpoint::ProjectionActivationId(activation),
        conversation_id: conversation.clone(),
        ledger: LedgerFrontier(reading.ledger_through),
        journal: JournalFrontier(reading.journal),
        transcript: TranscriptCursor::new(reading.transcript),
    })
}

pub(super) struct ValidatedCut<'a> {
    connection: &'a Connection,
    cut: &'a ResourceReadCut,
}

pub(super) fn validate<'a>(
    connection: &'a Connection,
    conversation: &ConversationId,
    expected: &'a ResourceReadCut,
    limits: ResourceLimits,
) -> Result<ValidatedCut<'a>, StoreError> {
    limits.validate()?;
    let actual = cut(connection, conversation)?;
    if expected.conversation_id != actual.conversation_id
        || expected.ledger > actual.ledger
        || expected.journal > actual.journal
        || expected.transcript > actual.transcript
        || expected.projection_activation > actual.projection_activation
    {
        return Err(StoreError::InvalidReference(
            "foreign or future compaction Resource Read Cut".into(),
        ));
    }
    if expected.projection_activation.0 > 0 {
        crate::sqlite::projection::validate_activation_boundary(
            connection,
            expected.projection_activation,
            expected.ledger,
            expected.journal,
        )?;
    }
    Ok(ValidatedCut {
        connection,
        cut: expected,
    })
}

/// Charge SQLite's raw byte size before moving the body into an owned Rust string.
fn body(
    row: &rusqlite::Row<'_>,
    page_bytes: &mut usize,
    limits: ResourceLimits,
) -> Result<String, StoreError> {
    let length: i64 = row.get(2).map_err(|e| storage(e.to_string()))?;
    let length = usize::try_from(length).map_err(|_| bound("invalid source record length"))?;
    let charged = page_bytes
        .checked_add(length)
        .ok_or_else(|| bound("source byte size overflow"))?;
    if length > limits.record_bytes || charged > limits.page_bytes {
        return Err(bound(
            "compaction source record or page byte bound exceeded",
        ));
    }
    let json: Option<String> = row.get(1).map_err(|e| storage(e.to_string()))?;
    *page_bytes = charged;
    json.ok_or_else(|| bound("compaction source record exceeds byte bound"))
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static BODY_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_body_decodes() -> usize {
    BODY_DECODES.with(|count| count.replace(0))
}
fn record_body_decode() {
    #[cfg(any(test, feature = "test-hooks"))]
    BODY_DECODES.with(|count| count.set(count.get() + 1));
}

/// Decode one borrowed SQLite row directly into the history owner's lease.
/// Unlike detached resource pages, the owner can spill the body immediately.
pub(super) fn history_message(row: &rusqlite::Row<'_>) -> Result<(u64, MessageBlock), StoreError> {
    let position = row.get(0).map_err(|e| storage(e.to_string()))?;
    let id: String = row.get(1).map_err(|e| storage(e.to_string()))?;
    let json = row
        .get_ref(2)
        .map_err(|e| storage(e.to_string()))?
        .as_str()
        .map_err(|e| storage(e.to_string()))?;
    record_body_decode();
    let message: MessageBlock = decode(json, "canonical history")?;
    if message.id().as_str() != id {
        return Err(StoreError::InvalidReference(
            "canonical history identity mismatch".into(),
        ));
    }
    Ok((position, message))
}

pub fn messages(
    connection: &Connection,
    conversation: &ConversationId,
    cut: &ResourceReadCut,
    after: LedgerFrontier,
    ids: Option<&[MessageId]>,
    limits: ResourceLimits,
) -> Result<ResourcePage<MessageBlock>, StoreError> {
    validate(connection, conversation, cut, limits)?;
    let mut page = ResourcePage {
        rows: Vec::new(),
        bytes: 0,
    };
    if let Some(ids) = ids {
        if ids.len() > limits.page_items
            || ids.iter().collect::<std::collections::BTreeSet<_>>().len() != ids.len()
        {
            return Err(bound("oversized or duplicate compaction keyed read"));
        }
        let mut query = connection.prepare_cached("SELECT message_ordinal,CASE WHEN octet_length(resolved_message_json)<=?3 THEN resolved_message_json END,octet_length(resolved_message_json) FROM canonical_messages WHERE message_id=?1 AND message_ordinal<=?2")
            .map_err(|e| storage(e.to_string()))?;
        for id in ids {
            let row = query
                .query_row(
                    params![id.as_str(), seq_to_i64(cut.ledger.0)?, limits.record_bytes],
                    |row| Ok((row.get::<_, i64>(0)?, body(row, &mut page.bytes, limits))),
                )
                .optional()
                .map_err(|e| storage(e.to_string()))?
                .ok_or_else(|| {
                    StoreError::InvalidReference(format!(
                        "Original {id} is absent at the Resource Read Cut"
                    ))
                })?;
            let json = row.1?;
            record_body_decode();
            let message: MessageBlock = decode(&json, "compaction Original")?;
            if message.id() != id {
                return Err(StoreError::InvalidReference(
                    "compaction Original identity mismatch".into(),
                ));
            }
            page.rows
                .push((nonnegative(row.0, "Ledger position")?, message));
        }
    } else {
        let mut query = connection.prepare_cached("SELECT message_ordinal,CASE WHEN octet_length(resolved_message_json)<=?3 THEN resolved_message_json END,octet_length(resolved_message_json),message_id FROM canonical_messages WHERE message_ordinal>?1 AND message_ordinal<=?2 ORDER BY message_ordinal LIMIT ?4")
            .map_err(|e| storage(e.to_string()))?;
        let mut rows = query
            .query(params![
                seq_to_i64(after.0)?,
                seq_to_i64(cut.ledger.0)?,
                limits.record_bytes,
                limits.page_items
            ])
            .map_err(|e| storage(e.to_string()))?;
        while let Some(row) = rows.next().map_err(|e| storage(e.to_string()))? {
            let bytes: usize = row.get(2).map_err(|e| storage(e.to_string()))?;
            if bytes > limits.record_bytes {
                return Err(bound("compaction source record byte bound exceeded"));
            }
            if !page.rows.is_empty() && bytes > limits.page_bytes.saturating_sub(page.bytes) {
                break;
            }
            record_body_decode();
            let message: MessageBlock = decode(
                &body(row, &mut page.bytes, limits)?,
                "compaction Ledger page",
            )?;
            let id: String = row.get(3).map_err(|e| storage(e.to_string()))?;
            if message.id().as_str() != id {
                return Err(StoreError::InvalidReference(
                    "compaction Ledger row identity mismatch".into(),
                ));
            }
            let position: i64 = row.get(0).map_err(|e| storage(e.to_string()))?;
            page.rows
                .push((nonnegative(position, "Ledger position")?, message));
        }
    }
    Ok(page)
}

pub fn events(
    connection: &Connection,
    conversation: &ConversationId,
    cut: &ResourceReadCut,
    after: JournalFrontier,
    limits: ResourceLimits,
) -> Result<ResourcePage<RuntimeEventEnvelope>, StoreError> {
    validate(connection, conversation, cut, limits)?;
    let mut query = connection.prepare_cached("SELECT wire_sequence,CASE WHEN octet_length(event_json)<=?3 THEN event_json END,octet_length(event_json),wire_conversation_id,event_id,attempt_num,attempt_id,turn_num,turn_id,event_timestamp FROM conversation_entries WHERE wire_sequence>?1 AND wire_sequence<=?2 ORDER BY wire_sequence LIMIT ?4")
        .map_err(|e| storage(e.to_string()))?;
    let mut rows = query
        .query(params![
            seq_to_i64(after.0)?,
            seq_to_i64(cut.journal.0)?,
            limits.record_bytes,
            limits.page_items
        ])
        .map_err(|e| storage(e.to_string()))?;
    let mut page = ResourcePage {
        rows: Vec::new(),
        bytes: 0,
    };
    while let Some(row) = rows.next().map_err(|e| storage(e.to_string()))? {
        let bytes: usize = row.get(2).map_err(|e| storage(e.to_string()))?;
        if bytes > limits.record_bytes {
            return Err(bound("compaction Journal record byte bound exceeded"));
        }
        if !page.rows.is_empty() && bytes > limits.page_bytes.saturating_sub(page.bytes) {
            break;
        }
        let payload = body(row, &mut page.bytes, limits)?;
        let sequence: i64 = row.get(0).map_err(|e| storage(e.to_string()))?;
        let position = nonnegative(sequence, "Journal position")?;
        let wire_conv: Option<String> = row.get(3).map_err(|e| storage(e.to_string()))?;
        let event_id: Option<String> = row.get(4).map_err(|e| storage(e.to_string()))?;
        let attempt_num: Option<i64> = row.get(5).map_err(|e| storage(e.to_string()))?;
        let attempt_raw: Option<String> = row.get(6).map_err(|e| storage(e.to_string()))?;
        let turn_num: Option<i64> = row.get(7).map_err(|e| storage(e.to_string()))?;
        let turn_raw: Option<String> = row.get(8).map_err(|e| storage(e.to_string()))?;
        let timestamp: String = row.get(9).map_err(|e| storage(e.to_string()))?;
        let event = crate::sqlite::event_envelope::decode_envelope(
            conversation.as_str(),
            position,
            wire_conv,
            event_id,
            attempt_num,
            attempt_raw,
            turn_num,
            turn_raw,
            &timestamp,
            &payload,
        )?;
        if event.sequence != position || event.conversation_id != *conversation {
            return Err(StoreError::InvalidReference(
                "compaction Journal row metadata mismatch".into(),
            ));
        }
        page.rows.push((position, event));
    }
    Ok(page)
}

/// Native message metadata and lifecycle facts selected under the same cut.
/// Local ownership comes from committed message facts, never transcript adjacency.
#[allow(clippy::too_many_lines)]
pub fn trajectory(
    connection: &Connection,
    conversation: &ConversationId,
    cut: &ResourceReadCut,
    after: LedgerFrontier,
    limits: ResourceLimits,
) -> Result<ResourcePage<crate::context_resources::TrajectoryMessage>, StoreError> {
    use crate::context_resources::{TrajectoryMessage, TrajectoryTool};
    use rustx_events::types::RuntimeEvent;
    use rustx_transcript::message::types::AssistantContentBlock;
    let source = messages(connection, conversation, cut, after, None, limits)?;
    let mut bytes = source.bytes;
    let mut result = Vec::new();
    for (position, message) in source.rows {
        let transcript: Option<u64> = connection.query_row_cached("SELECT position FROM ledger_entries WHERE message_id=?1 AND transcript_kind='message' AND position<=?2", params![message.id().as_str(), cut.transcript.get()], |r|r.get(0)).optional().map_err(|e|storage(e.to_string()))?;
        let mut query = connection.prepare_cached("SELECT e.wire_sequence,e.wire_conversation_id,e.event_id,e.attempt_num,e.attempt_id,e.turn_num,e.turn_id,e.event_timestamp,CASE WHEN octet_length(e.event_json)<=?4 THEN e.event_json END,octet_length(e.event_json) FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=2 AND r.ref_key=?1 AND r.kind_code=?2 AND r.wire_sequence<=?3 ORDER BY r.wire_sequence DESC LIMIT 1").map_err(|e|storage(e.to_string()))?;
        let kind = match &message {
            MessageBlock::Assistant(_) => "assistant_message_committed",
            MessageBlock::Tool(_) => "tool_message_committed",
            MessageBlock::User(_) => "context_contribution_emitted",
        };
        let conv_key: String = connection
            .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
            .map_err(|e| storage(e.to_string()))?;
        let kind_code = crate::sqlite::event_kind_key::code_for_name(kind).unwrap_or(-1);
        let committed: Option<RuntimeEventEnvelope> = query
            .query_row(
                params![
                    message.id().as_str(),
                    kind_code,
                    cut.journal.0,
                    limits.record_bytes
                ],
                |row| {
                    let seq: u64 = row.get(0)?;
                    let wire_conv: Option<String> = row.get(1)?;
                    let event_id: Option<String> = row.get(2)?;
                    let attempt_num: Option<i64> = row.get(3)?;
                    let attempt_raw: Option<String> = row.get(4)?;
                    let turn_num: Option<i64> = row.get(5)?;
                    let turn_raw: Option<String> = row.get(6)?;
                    let timestamp: String = row.get(7)?;
                    let payload: Option<String> = row.get(8)?;
                    let size: usize = row.get(9)?;
                    Ok((seq, wire_conv, event_id, attempt_num, attempt_raw, turn_num, turn_raw, timestamp, payload, size))
                },
            )
            .optional()
            .map_err(|e| storage(e.to_string()))?
            .map(|(seq, wire_conv, event_id, attempt_num, attempt_raw, turn_num, turn_raw, timestamp, payload, size)| {
                let payload = payload.ok_or_else(|| bound("trajectory commit exceeds bound"))?;
                bytes = bytes.checked_sub(size).ok_or_else(|| bound("trajectory bytes exceed budget"))?;
                crate::sqlite::event_envelope::decode_envelope(
                    &conv_key, seq, wire_conv, event_id, attempt_num, attempt_raw, turn_num, turn_raw, &timestamp, &payload,
                )
            })
            .transpose()?;
        let mut tools = Vec::new();
        if let MessageBlock::Assistant(assistant) = &message {
            for (index, block) in assistant.content.iter().enumerate() {
                let AssistantContentBlock::ToolCall(call) = block else {
                    continue;
                };
                let occurrence = rustx_transcript::message::types::ToolCallOccurrenceRef::new(
                    assistant.id.clone(),
                    rustx_transcript::message::types::ContentBlockIndex::new(
                        u32::try_from(index).map_err(|_| {
                            bound("trajectory block count exceeds coordinate budget")
                        })?,
                    ),
                );
                let mut facts = Vec::new();
                if let Some(commit) = &committed
                    && let (Some(attempt), Some(turn)) = (&commit.attempt_id, &commit.turn_id)
                {
                    let mut query = connection.prepare_cached("SELECT e.wire_sequence,e.wire_conversation_id,e.event_id,e.attempt_num,e.attempt_id,e.turn_num,e.turn_id,e.event_timestamp,CASE WHEN octet_length(e.event_json)<=?5 THEN e.event_json END,octet_length(e.event_json) FROM tool_call_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.call_id=?1 AND r.attempt_key=rustx_attempt_key_text(?2) AND r.turn_key=(CASE WHEN ?3 IS NULL THEN '' WHEN ?3=CAST(CAST(?3 AS INTEGER) AS TEXT) THEN 'n:' || ?3 ELSE 't:' || ?3 END) AND r.wire_sequence<=?4 AND r.kind_code IN (13,14,15) ORDER BY r.wire_sequence LIMIT 3").map_err(|e|storage(e.to_string()))?;
                    let mut rows = query
                        .query(params![
                            call.id.as_str(),
                            attempt.as_str(),
                            turn.as_str(),
                            cut.journal.0,
                            limits.record_bytes
                        ])
                        .map_err(|e| storage(e.to_string()))?;
                    while let Some(row) = rows.next().map_err(|e| storage(e.to_string()))? {
                        let seq: u64 = row.get(0).map_err(|e| storage(e.to_string()))?;
                        let wire_conv: Option<String> = row.get(1).map_err(|e| storage(e.to_string()))?;
                        let event_id: Option<String> = row.get(2).map_err(|e| storage(e.to_string()))?;
                        let attempt_num: Option<i64> = row.get(3).map_err(|e| storage(e.to_string()))?;
                        let attempt_raw: Option<String> = row.get(4).map_err(|e| storage(e.to_string()))?;
                        let turn_num: Option<i64> = row.get(5).map_err(|e| storage(e.to_string()))?;
                        let turn_raw: Option<String> = row.get(6).map_err(|e| storage(e.to_string()))?;
                        let timestamp: String = row.get(7).map_err(|e| storage(e.to_string()))?;
                        let payload: Option<String> = row.get(8).map_err(|e| storage(e.to_string()))?;
                        let size: usize = row.get(9).map_err(|e| storage(e.to_string()))?;
                        let payload = payload.ok_or_else(|| bound("trajectory lifecycle exceeds bound"))?;
                        bytes = bytes.checked_sub(size).ok_or_else(|| bound("trajectory bytes exceed budget"))?;
                        facts.push(crate::sqlite::event_envelope::decode_envelope(
                            &conv_key, seq, wire_conv, event_id, attempt_num, attempt_raw, turn_num, turn_raw, &timestamp, &payload,
                        )?);
                    }
                    if facts
                        .iter()
                        .filter(|e| matches!(e.event, RuntimeEvent::ToolExecutionStarted { .. }))
                        .count()
                        > 1
                        || facts
                            .iter()
                            .filter(|e| {
                                matches!(
                                    e.event,
                                    RuntimeEvent::ToolExecutionCompleted { .. }
                                        | RuntimeEvent::ToolExecutionFailed { .. }
                                )
                            })
                            .count()
                            > 1
                    {
                        return Err(StoreError::InvalidReference(
                            "ambiguous physical tool lifecycle within committed Step".into(),
                        ));
                    }
                }
                tools.push(TrajectoryTool { occurrence, facts });
            }
        }
        result.push((
            position,
            TrajectoryMessage {
                message,
                transcript_position: transcript.map(TranscriptCursor::new),
                committed,
                tools,
            },
        ));
    }
    let page = ResourcePage {
        rows: result,
        bytes,
    };
    let encoded = crate::context_resources::bounded_encoded_len(&page.rows, limits.page_bytes)?;
    Ok(ResourcePage {
        rows: page.rows,
        bytes: encoded,
    })
}

pub(super) fn dependencies<'a>(
    connection: &'a Connection,
    scope: &'a ConversationId,
    cut: &'a ResourceReadCut,
) -> impl FnMut(&CanonicalMessageRef, bool) -> Result<CanonicalDependency, StoreError> + 'a {
    let mut checked = None;
    move |source, required| {
        let bound = match &checked {
            Some(bound) => bound,
            None => checked.insert(validate(connection, scope, cut, ResourceLimits::default())?),
        };
        bound.dependency(source, required)
    }
}

impl ValidatedCut<'_> {
    pub(super) fn dependency(
        &self,
        source: &CanonicalMessageRef,
        body_required: bool,
    ) -> Result<CanonicalDependency, StoreError> {
        let Self { connection, cut } = *self;
        let scope = &cut.conversation_id;
        if source.conversation_id != *scope {
            return Err(StoreError::InvalidReference(
                "foreign provenance source".into(),
            ));
        }
        if body_required {
            let mut query = connection
                .prepare_cached(
                    "SELECT message_ordinal, message_id, resolved_message_json
                 FROM canonical_messages WHERE message_id=?1 AND message_ordinal<=?2",
                )
                .map_err(|e| storage(e.to_string()))?;
            let mut rows = query
                .query(params![source.message_id.as_str(), cut.ledger.0])
                .map_err(|e| storage(e.to_string()))?;
            let row = rows
                .next()
                .map_err(|e| storage(e.to_string()))?
                .ok_or_else(|| StoreError::InvalidReference("missing immutable body".into()))?;
            let (position, body) = history_message(row)?;
            if body.is_aborted_assistant() {
                return Err(StoreError::InvalidReference(
                    "aborted Assistant cannot be selected as model input".into(),
                ));
            }
            return Ok(CanonicalDependency {
                frontier: LedgerFrontier(position),
                reference: CanonicalMessageRef::of(scope, &body),
                body: Some(body),
            });
        }
        let row: Option<(u64, String)> = connection
            .query_row_cached(
                "SELECT message_ordinal, rustx_content_digest(resolved_message_json)
             FROM canonical_messages WHERE message_id=?1 AND message_ordinal<=?2",
                params![source.message_id.as_str(), cut.ledger.0],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| storage(e.to_string()))?;
        let (position, digest) = row.ok_or_else(|| {
            StoreError::InvalidReference("missing immutable provenance fact".into())
        })?;
        Ok(CanonicalDependency {
            frontier: LedgerFrontier(position),
            reference: CanonicalMessageRef {
                content_digest: digest,
                ..source.clone()
            },
            body: None,
        })
    }
}

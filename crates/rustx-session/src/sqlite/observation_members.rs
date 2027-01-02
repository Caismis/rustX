//! Finite process facts over the original canonical/Journal membership.
use super::observation_execution as execution;
use super::observation_response::MountedAttempt;
use super::{Connection, OptionalExtension, StoreError, params, storage};
use crate::sqlite::statements::FixedStatements;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_observation::content::{CanonicalContentLocator, ContentRef};
use std::sync::LazyLock;

pub type Captured = crate::observation::AttemptMemberCounts;
pub(super) type Start = (u64, chrono::DateTime<chrono::Utc>);

static MEMBERS: LazyLock<String> =
    LazyLock::new(|| with_headers(&super::reading::attempt_facts::LINEAGE));
const MEMBER_HEADER:&str="a.message_ordinal,
                CASE WHEN a.message_object AND a.message_id=a.event_json->>'$.message_id' AND a.header_json->>'$.role'='assistant'
                      AND a.header_json->>'$.ledger_position'=a.message_ordinal
                      AND a.header_json->>'$.identity' IS CASE WHEN octet_length(a.message_id)<=256 THEN a.message_id END
                     THEN a.header_json->>'$.tool_call_count' END,
                CASE WHEN a.transcript_kind='message' THEN a.id END";

const RESPONSE_COLUMNS: &str = concat!(
    "CASE WHEN a.kind_code<>", journal_key!(inbound_turn_adopted), " THEN a.event_json END,
     a.wire_sequence,
     CASE WHEN a.kind_code=", journal_key!(assistant_message_committed), " THEN a.message_ordinal END,
     CASE WHEN a.kind_code=", journal_key!(assistant_message_committed), " THEN a.message_id END,
     CASE WHEN a.kind_code=", journal_key!(assistant_message_committed), " AND a.message_object THEN a.header_json END,
     CASE WHEN a.kind_code=", journal_key!(assistant_message_committed), " AND a.transcript_kind='message' THEN a.id END,
     a.wire_conversation_id, a.attempt_num, a.attempt_id,
     a.event_id, a.turn_num, a.turn_id, a.event_timestamp,
     CASE WHEN a.kind_code IN (", journal_key!(inbound_turn_adopted), ",", journal_key!(attempt_started), ") THEN
         (SELECT tp.prompt_ordinal FROM turn_prompts tp
          WHERE tp.conversation_id=a.conversation_id
            AND tp.attempt_key=(CASE WHEN a.attempt_num IS NOT NULL THEN 'n:' || a.attempt_num WHEN a.attempt_id IS NOT NULL THEN 't:' || a.attempt_id ELSE '' END)
            AND tp.wire_sequence=a.wire_sequence LIMIT 1)
     END"
);

static RECENT: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT {RESPONSE_COLUMNS} FROM entries a INDEXED BY entries_wire
         WHERE a.conversation_id=rustx_conversation_row()
           AND a.wire_sequence>?1 AND a.wire_sequence<=?2
           AND (a.attempt_num IS NOT NULL OR a.attempt_id IS NOT NULL)
           AND {}
         ORDER BY a.wire_sequence",
        super::observation_statistics::statistic_kinds!(model_retry_scheduled)
    )
});

const DEFERRED_IDENTITY: &[u8] = &[];

#[derive(serde::Deserialize)]
struct MemberHeaderCheck<'a> {
    role: &'a str,
    ledger_position: u64,
    #[serde(default)]
    identity: Option<&'a str>,
    tool_call_count: u64,
}

struct ResponseRow {
    payload: Option<String>,
    sequence: u64,
    message_ordinal: Option<u64>,
    message_id: Option<String>,
    header_json: Option<Vec<u8>>,
    transcript_id: Option<u64>,
    wire_conv: Option<String>,
    attempt_num: Option<i64>,
    attempt_raw: Option<String>,
    event_id: Option<String>,
    turn_num: Option<i64>,
    turn_raw: Option<String>,
    timestamp: String,
    prompt_ordinal: Option<u64>,
}

impl ResponseRow {
    fn from_sqlite(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            payload: row.get(0)?,
            sequence: row.get(1)?,
            message_ordinal: row.get(2)?,
            message_id: row.get(3)?,
            header_json: row.get(4)?,
            transcript_id: row.get(5)?,
            wire_conv: row.get(6)?,
            attempt_num: row.get(7)?,
            attempt_raw: row.get(8)?,
            event_id: row.get(9)?,
            turn_num: row.get(10)?,
            turn_raw: row.get(11)?,
            timestamp: row.get(12)?,
            prompt_ordinal: row.get(13)?,
        })
    }

    fn member_header(&self, expected_message_id: &rustx_identity::MessageId) -> Option<(u64, u64, Option<u64>)> {
        let ordinal = self.message_ordinal?;
        if self.message_id.as_deref() != Some(expected_message_id.as_str()) {
            return None;
        }
        let bytes = self.header_json.as_deref()?;
        let parsed: MemberHeaderCheck<'_> = serde_json::from_slice(bytes).ok()?;
        let expected_identity = (expected_message_id.as_str().len() <= 256)
            .then_some(expected_message_id.as_str());
        if parsed.role != "assistant"
            || parsed.ledger_position != ordinal
            || parsed.identity != expected_identity
        {
            return None;
        }
        Some((ordinal, parsed.tool_call_count, self.transcript_id))
    }
}

fn placeholders(start: usize, count: usize) -> String {
    let mut out = String::with_capacity(count * 4);
    for i in 0..count {
        if i > 0 {
            out.push(',');
        }
        out.push('?');
        out.push_str(&(start + i).to_string());
    }
    out
}

fn prompt_identities(
    connection: &Connection,
    ordinals: &[u64],
) -> Result<std::collections::BTreeMap<u64, Option<rustx_identity::MessageId>>, StoreError> {
    let mut resolved = std::collections::BTreeMap::new();
    if ordinals.is_empty() {
        return Ok(resolved);
    }
    let list = placeholders(1, ordinals.len());
    let sql = format!(
        "SELECT p.message_ordinal, coalesce(p.header_json->>'$.identity', x'')
         FROM entries p INDEXED BY entries_message_ordinal
         WHERE p.conversation_id=rustx_conversation_row()
           AND p.message_ordinal IN ({list})
           AND p.header_json IS NOT NULL"
    );
    let mut stmt = connection
        .prepare_cached(&sql)
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    let mut rows = stmt
        .query(rusqlite::params_from_iter(ordinals.iter().copied()))
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    while let Some(row) = rows
        .next()
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?
    {
        let ordinal: u64 = row
            .get(0)
            .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
        let value: rusqlite::types::Value = row
            .get(1)
            .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
        let id = match value {
            rusqlite::types::Value::Blob(bytes) if bytes == DEFERRED_IDENTITY => None,
            rusqlite::types::Value::Text(id) => Some(rustx_identity::MessageId::new(id)),
            _ => return Err(storage("native retry message header unavailable")),
        };
        resolved.insert(ordinal, id);
    }
    if resolved.len() != ordinals.len() {
        return Err(storage("native retry message header unavailable"));
    }
    Ok(resolved)
}

fn with_headers(query: &str) -> String {
    let env_cols = super::event_envelope::prefixed_envelope_columns("a");
    format!(
        "SELECT {env_cols},{MEMBER_HEADER},rustx_conversation()
         FROM entries a INDEXED BY entries_wire
         WHERE a.conversation_id=rustx_conversation_row()
           AND a.wire_sequence IN (SELECT wire_sequence FROM ({query}))
         ORDER BY a.wire_sequence"
    )
}

pub fn members(
    connection: &Connection,
    attempt: &rustx_identity::AttemptId,
    through: u64,
) -> Result<Captured, StoreError> {
    let mut counts = Captured::default();
    let start = attempt_start(connection, attempt, through)?;
    execution::scan(connection, &MEMBERS, attempt, through, |event, row| {
        fold(connection, &mut counts, event, row, 9, start)
    })?;
    Ok(counts)
}

pub(super) type Attempts = std::collections::BTreeMap<String, (u64, MountedAttempt)>;

#[allow(clippy::too_many_lines)]
pub(super) fn page(
    connection: &Connection,
    keys: &std::collections::BTreeSet<&str>,
    through: u64,
    mut statistics: Option<&mut super::observation_statistics::MountedStatistics>,
    mut observe: impl FnMut(&RuntimeEventEnvelope) -> Result<(), StoreError>,
) -> Result<Attempts, StoreError> {
    let mut states = std::collections::BTreeMap::new();
    let split = if statistics.is_some() {
        super::observation_statistics::checkpoint(through)
    } else {
        through
    };
    let error = |e: rusqlite::Error| super::sqlite_error(&e, e.to_string());
    let need_responses = split != 0 && !keys.is_empty();
    let need_recent = split < through;
    if !need_responses && !need_recent {
        return Ok(states);
    }
    let conv_key: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
        .map_err(error)?;
    let mut process_row = |item: ResponseRow| -> Result<(), StoreError> {
        let wire_conv = item.wire_conv.as_deref().unwrap_or(conv_key.as_str());
        let attempt = match (&item.attempt_raw, item.attempt_num) {
            (Some(raw), _) => std::borrow::Cow::Borrowed(raw.as_str()),
            (None, Some(num)) => std::borrow::Cow::Owned(format!("{wire_conv}-attempt-{num}")),
            (None, None) => return Err(storage("execution fact disagrees with native Journal owner")),
        };
        let sequence = item.sequence;
        let selected = keys.contains(attempt.as_ref());
        let event = item
            .payload
            .as_deref()
            .map(|payload| {
                super::event_envelope::decode_envelope(
                    &conv_key,
                    sequence,
                    item.wire_conv.clone(),
                    item.event_id.clone(),
                    None,
                    Some(attempt.as_ref().to_owned()),
                    item.turn_num,
                    item.turn_raw.clone(),
                    &item.timestamp,
                    payload,
                )
            })
            .transpose()?;
        if let Some(event) = &event {
            if event.sequence != sequence
                || event
                    .attempt_id
                    .as_ref()
                    .map(rustx_identity::AttemptId::as_str)
                    != Some(attempt.as_ref())
            {
                return Err(storage(
                    "execution fact disagrees with native Journal owner",
                ));
            }
            if sequence > split
                && let Some(stats) = statistics.as_deref_mut()
            {
                stats.replay(connection, event)?;
            }
        }
        if !selected {
            return Ok(());
        }
        let (anchor, state) = states
            .entry(attempt.as_ref().to_owned())
            .or_insert_with(|| (0, MountedAttempt::default()));
        if state.retry.is_none()
            && let Some(position) = item.prompt_ordinal
        {
            state.retry = Some((position, None));
        }
        let Some(event) = event else { return Ok(()) };
        observe(&event)?;
        execution::fold(&event, &mut state.execution)?;
        if matches!(event.event, RuntimeEvent::AttemptStarted { .. }) {
            state.start = Some((sequence, event.timestamp));
        } else if owner(&event).is_some() {
            *anchor = sequence;
            let header = if let RuntimeEvent::AssistantMessageCommitted { message_id, .. } = &event.event {
                Some(
                    item.member_header(message_id)
                        .ok_or_else(|| storage("native member header unavailable"))?,
                )
            } else {
                None
            };
            fold_member(&mut state.counts, &event, state.start, header, |locator| {
                deferred_identity(connection, &event.conversation_id, locator)
            })?;
        }
        Ok(())
    };
    if need_responses {
        let mut canonical_nums = Vec::new();
        let mut non_canonical = Vec::new();
        for &key in keys {
            match super::event_envelope::parse_attempt_key(
                &conv_key,
                Some(&rustx_identity::AttemptId::new(key)),
            ) {
                (Some(num), None) => canonical_nums.push(num),
                _ => non_canonical.push(key),
            }
        }
        let mut collected = Vec::new();
        if !canonical_nums.is_empty() {
            let list = placeholders(2, canonical_nums.len());
            let sql = format!(
                "SELECT {RESPONSE_COLUMNS} FROM entries a INDEXED BY entries_attempt_seq
                 WHERE a.conversation_id=rustx_conversation_row()
                   AND a.attempt_num IN ({list})
                   AND a.wire_sequence<=?1
                   AND a.kind_code BETWEEN {} AND {}",
                journal_key!(model_retry_scheduled),
                journal_key!(attempt_limit_exceeded),
            );
            let mut query = connection.prepare_cached(&sql).map_err(error)?;
            let mut bound: Vec<rusqlite::types::Value> = Vec::with_capacity(1 + canonical_nums.len());
            bound.push(rusqlite::types::Value::Integer(super::seq_to_i64(split)?));
            for num in canonical_nums {
                bound.push(rusqlite::types::Value::Integer(num));
            }
            let mut rows = query
                .query(rusqlite::params_from_iter(bound))
                .map_err(error)?;
            while let Some(row) = rows.next().map_err(error)? {
                collected.push(ResponseRow::from_sqlite(row).map_err(error)?);
            }
        }
        if !non_canonical.is_empty() {
            let list = placeholders(2, non_canonical.len());
            let sql = format!(
                "SELECT {RESPONSE_COLUMNS} FROM event_refs r
                 CROSS JOIN entries a INDEXED BY entries_wire
                   ON a.conversation_id=r.conversation_id AND a.wire_sequence=r.wire_sequence
                 WHERE r.conversation_id=rustx_conversation_row()
                   AND r.scope_kind=16 AND r.ref_key IN ({list})
                   AND r.kind_code BETWEEN {} AND {}
                   AND r.wire_sequence<=?1",
                journal_key!(model_retry_scheduled),
                journal_key!(attempt_limit_exceeded),
            );
            let mut query = connection.prepare_cached(&sql).map_err(error)?;
            let mut bound: Vec<rusqlite::types::Value> = Vec::with_capacity(1 + non_canonical.len());
            bound.push(rusqlite::types::Value::Integer(super::seq_to_i64(split)?));
            for key in non_canonical {
                bound.push(rusqlite::types::Value::Text(key.to_owned()));
            }
            let mut rows = query
                .query(rusqlite::params_from_iter(bound))
                .map_err(error)?;
            while let Some(row) = rows.next().map_err(error)? {
                collected.push(ResponseRow::from_sqlite(row).map_err(error)?);
            }
        }
        if collected.len() > 1 {
            collected.sort_unstable_by_key(|row| row.sequence);
        }
        for item in collected {
            process_row(item)?;
        }
    }
    if need_recent {
        let mut query = connection.prepare_cached(&RECENT).map_err(error)?;
        let mut rows = query.query([split, through]).map_err(error)?;
        while let Some(row) = rows.next().map_err(error)? {
            process_row(ResponseRow::from_sqlite(row).map_err(error)?)?;
        }
    }
    let ordinals: Vec<u64> = states
        .values()
        .filter_map(|(_, state)| match state.retry {
            Some((position, None)) => Some(position),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let prompt_ids = prompt_identities(connection, &ordinals)?;
    for (_, state) in states.values_mut() {
        if let Some((position, id @ None)) = &mut state.retry {
            *id = prompt_ids
                .get(position)
                .cloned()
                .ok_or_else(|| storage("native retry message header unavailable"))?;
        }
        state.finish_if_ended();
    }
    Ok(states)
}

fn fold(
    connection: &Connection,
    counts: &mut Captured,
    event: &RuntimeEventEnvelope,
    row: &rusqlite::Row<'_>,
    header_offset: usize,
    start: Option<Start>,
) -> Result<(), StoreError> {
    let row_error = |error: rusqlite::Error| super::sqlite_error(&error, error.to_string());
    let header = if matches!(event.event, RuntimeEvent::AssistantMessageCommitted { .. }) {
        let ordinal: Option<u64> = row.get(header_offset).map_err(row_error)?;
        let tools: Option<u64> = row.get(header_offset + 1).map_err(row_error)?;
        let cursor: Option<u64> = row.get(header_offset + 2).map_err(row_error)?;
        Some((
            ordinal.ok_or_else(|| storage("native member header unavailable"))?,
            tools.ok_or_else(|| storage("native member header unavailable"))?,
            cursor,
        ))
    } else {
        None
    };
    fold_member(counts, event, start, header, |locator| {
        deferred_identity(connection, &event.conversation_id, locator)
    })
}

pub(super) fn fold_member(
    counts: &mut Captured,
    event: &RuntimeEventEnvelope,
    start: Option<Start>,
    header: Option<(u64, u64, Option<u64>)>,
    deferred: impl FnOnce(CanonicalContentLocator) -> Result<ContentRef, StoreError>,
) -> Result<(), StoreError> {
    counts.process = Some(process_event(event, counts.process.take(), start)?);
    match &event.event {
        RuntimeEvent::AttemptCompleted { finish_reason, .. } => {
            use rustx_transcript::model::finish::ModelFinishReason;
            counts.completed_response = counts.final_message_locator.is_some()
                && matches!(
                    finish_reason,
                    ModelFinishReason::Stop | ModelFinishReason::Refusal
                );
        }
        RuntimeEvent::AssistantMessageCommitted {
            message_id,
            aborted,
        } => {
            let (position, tools, cursor) =
                header.ok_or_else(|| storage("native member header unavailable"))?;
            add_message(counts, tools, cursor)?;
            counts.completed_response = false;
            if !aborted {
                member_identity(counts, message_id, position, deferred)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn owner(event: &RuntimeEventEnvelope) -> Option<&rustx_identity::AttemptId> {
    event.attempt_id.as_ref().filter(|_| {
        matches!(
            event.event,
            RuntimeEvent::AssistantMessageCommitted { .. }
                | RuntimeEvent::AttemptCompleted { .. }
                | RuntimeEvent::AttemptCancelled { .. }
                | RuntimeEvent::AttemptFailed { .. }
                | RuntimeEvent::AttemptTimedOut { .. }
                | RuntimeEvent::AttemptLimitExceeded { .. }
        )
    })
}

fn attempt_start(
    connection: &Connection,
    attempt: &rustx_identity::AttemptId,
    through: u64,
) -> Result<Option<Start>, StoreError> {
    let started: Option<(u64, String)> = connection.query_row_cached(
        concat!(
            "SELECT wire_sequence,event_timestamp FROM (
                SELECT wire_sequence,event_timestamp FROM entries INDEXED BY entries_attempt_seq
                WHERE conversation_id=rustx_conversation_row() AND attempt_num=rustx_attempt_num(?1)
                  AND wire_sequence<=?2 AND kind_code=", journal_key!(attempt_started), "
                UNION ALL
                SELECT r.wire_sequence,e.event_timestamp FROM event_refs r
                CROSS JOIN entries e INDEXED BY entries_wire
                  ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence
                WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=16 AND r.ref_key=?1
                  AND r.wire_sequence<=?2 AND r.kind_code=", journal_key!(attempt_started), "
             ) ORDER BY wire_sequence DESC LIMIT 1"
        ),
        params![attempt.as_str(), through], |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    started
        .map(|(sequence, timestamp)| {
            let time = chrono::DateTime::parse_from_rfc3339(&timestamp)
                .map_err(|_| storage("native member clock is corrupt"))?;
            Ok((sequence, time.with_timezone(&chrono::Utc)))
        })
        .transpose()
}

fn process_event(
    event: &RuntimeEventEnvelope,
    previous: Option<crate::observation::MemberProcessHeader>,
    started: Option<Start>,
) -> Result<crate::observation::MemberProcessHeader, StoreError> {
    use crate::reading::TurnProcessOutcome as Outcome;
    let attempt = event
        .attempt_id
        .as_ref()
        .ok_or_else(|| storage("member owner absent"))?;
    let mut owner = if let Some(previous) = previous {
        previous
    } else {
        crate::observation::MemberProcessHeader {
            conversation_id: event.conversation_id.clone(),
            attempt_id: (attempt.as_str().len() <= 512).then(|| attempt.clone()),
            attempt_id_source: if attempt.as_str().len() > 512 {
                Some(super::observation_identity::journal(
                    started
                        .as_ref()
                        .map_or(event.sequence, |(sequence, _)| *sequence),
                    attempt,
                )?)
            } else {
                None
            },
            event_id: None,
            outcome: Outcome::Running,
            cancellation_reason: None,
            started_at: started.map(|(_, time)| time),
            ended_at: None,
            native_start: started.as_ref().map(|(sequence, _)| *sequence),
            native_terminal: None,
            owner_anchor: started
                .as_ref()
                .map_or(event.sequence, |(sequence, _)| *sequence),
        }
    };
    let outcome = match event.event {
        RuntimeEvent::AttemptCompleted { .. } => Some(Outcome::Completed),
        RuntimeEvent::AttemptCancelled { .. } => Some(Outcome::Cancelled),
        RuntimeEvent::AttemptFailed { .. } => Some(Outcome::Failed),
        RuntimeEvent::AttemptTimedOut { .. } => Some(Outcome::TimedOut),
        RuntimeEvent::AttemptLimitExceeded { .. } => Some(Outcome::LimitExceeded),
        _ => None,
    };
    if let Some(outcome) = outcome {
        owner.outcome = outcome;
        if let RuntimeEvent::AttemptCancelled { reason, .. } = event.event {
            owner.cancellation_reason = Some(reason);
        }
        owner.event_id = (event.event_id.as_str().len() <= 256).then(|| event.event_id.clone());
        owner.ended_at = Some(event.timestamp);
        owner.native_terminal = Some(event.sequence);
    }
    Ok(owner)
}
fn deferred_identity(
    connection: &Connection,
    conversation: &rustx_identity::ConversationId,
    locator: CanonicalContentLocator,
) -> Result<ContentRef, StoreError> {
    use rustx_observation::content::{
        CanonicalContentComponent, ContentRepresentation, ContentSource,
    };
    let source = ContentSource::CanonicalMessageBlock {
        component: CanonicalContentComponent::MessageMetadata,
        locator,
        block_index: rustx_transcript::message::types::ContentBlockIndex::new(0),
    };
    crate::sqlite::content::descriptor(
        connection,
        conversation,
        &source,
        ContentRepresentation::CanonicalJsonV1,
    )?
    .ok_or_else(|| storage("native member identity source unavailable"))
}

fn member_identity(
    counts: &mut Captured,
    message: &rustx_identity::MessageId,
    position: u64,
    deferred: impl FnOnce(CanonicalContentLocator) -> Result<ContentRef, StoreError>,
) -> Result<(), StoreError> {
    let locator = CanonicalContentLocator::ByLedgerPosition { position };
    let inline = message.as_str().len() <= 256;
    counts.final_message_id = inline.then(|| message.clone());
    counts.final_message_id_deferred = !inline;
    counts.final_message_id_source = if inline {
        None
    } else {
        Some(deferred(locator.clone())?)
    };
    counts.final_message_locator = Some(locator);
    Ok(())
}
// Unsuccessful attempts have no final response. Only the member totals and
// earliest visible cursor survive in their terminal transcript entry.
fn terminal_counts(
    connection: &Connection,
    attempt: &rustx_identity::AttemptId,
    sequence: u64,
) -> Result<Captured, StoreError> {
    let conv_key: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    if let (Some(attempt_num), None) =
        super::event_envelope::parse_attempt_key(conv_key.as_str(), Some(attempt))
    {
        connection.query_row_cached(
            concat!("SELECT count(*), coalesce(sum(m.header_json->>'$.tool_call_count'),0),
                    min(CASE WHEN m.transcript_kind='message' THEN m.id END)
             FROM entries a INDEXED BY entries_attempt_seq
             LEFT JOIN entries m ON m.conversation_id=a.conversation_id AND m.message_id=a.event_json->>'$.message_id'
             WHERE a.conversation_id=rustx_conversation_row() AND a.attempt_num=?1
               AND a.kind_code=", journal_key!(assistant_message_committed), " AND a.wire_sequence<?2
             HAVING count(*)=count(CASE WHEN m.header_json->>'$.role'='assistant'
                                       THEN m.header_json->>'$.tool_call_count' END)"),
            params![attempt_num, sequence],
            |row| Ok(Captured {
                message_count: row.get(0)?,
                tool_call_count: row.get(1)?,
                first_cursor: row.get::<_, Option<u64>>(2)?.map(super::TranscriptCursor::new),
                ..Default::default()
            }),
        ).map_err(|error| super::sqlite_error(&error, "terminal member totals unavailable"))
    } else {
        connection.query_row_cached(
            concat!("SELECT count(*), coalesce(sum(m.header_json->>'$.tool_call_count'),0),
                    min(CASE WHEN m.transcript_kind='message' THEN m.id END)
             FROM event_refs r
             CROSS JOIN entries a INDEXED BY entries_wire
               ON a.conversation_id=r.conversation_id AND a.wire_sequence=r.wire_sequence
             LEFT JOIN entries m ON m.conversation_id=a.conversation_id AND m.message_id=a.event_json->>'$.message_id'
             WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=16 AND r.ref_key=?1
               AND r.kind_code=", journal_key!(assistant_message_committed), " AND r.wire_sequence<?2
             HAVING count(*)=count(CASE WHEN m.header_json->>'$.role'='assistant'
                                       THEN m.header_json->>'$.tool_call_count' END)"),
            params![attempt.as_str(), sequence],
            |row| Ok(Captured {
                message_count: row.get(0)?,
                tool_call_count: row.get(1)?,
                first_cursor: row.get::<_, Option<u64>>(2)?.map(super::TranscriptCursor::new),
                ..Default::default()
            }),
        ).map_err(|error| super::sqlite_error(&error, "terminal member totals unavailable"))
    }
}

fn add_message(counts: &mut Captured, tools: u64, cursor: Option<u64>) -> Result<(), StoreError> {
    counts.message_count = counts
        .message_count
        .checked_add(1)
        .ok_or_else(|| storage("native member count exhausted"))?;
    counts.tool_call_count = counts
        .tool_call_count
        .checked_add(tools)
        .ok_or_else(|| storage("native member Tool count exhausted"))?;
    if let Some(cursor) = cursor {
        counts.first_cursor = Some(super::TranscriptCursor::new(
            counts
                .first_cursor
                .map_or(cursor, |previous| previous.get().min(cursor)),
        ));
    }
    Ok(())
}

pub fn inherited_members(connection: &Connection, ordinal: u64) -> Result<Captured, StoreError> {
    let turn = super::provenance::turn_at(connection, super::seq_to_i64(ordinal)?)?;
    let closing: Option<String> = connection.query_row_cached(
        "SELECT provenance_payload->>'$.closing_message_id' FROM documents WHERE kind='response_provenance' AND scope=rustx_conversation_row() AND json_extract(provenance_payload,'$.origin.conversation_id')=?1 AND json_extract(provenance_payload,'$.origin.attempt_id')=?2 LIMIT 1",
        params![turn.id.conversation_id.as_str(), turn.id.attempt_id.as_str()],
        |row| row.get(0),
    ).optional().map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    let source = if turn.id.attempt_id.as_str().len() > 512 {
        Some(super::observation_identity::inherited(
            connection,
            crate::observation::turn::InheritedAttemptIdentityKind::Turn,
            ordinal,
        )?)
    } else {
        None
    };
    inherited_turn_members(connection, &turn, closing.as_deref(), source)
}

pub(super) fn inherited_turn_members(
    connection: &Connection,
    turn: &crate::reading::TurnReadingProvenance,
    closing: Option<&str>,
    attempt_id_source: Option<crate::observation::turn::AttemptIdentitySource>,
) -> Result<Captured, StoreError> {
    let mut counts = crate::observation::AttemptMemberCounts {
        process: Some(crate::observation::MemberProcessHeader {
            cancellation_reason: None,
            conversation_id: turn.id.conversation_id.clone(),
            attempt_id: attempt_id_source
                .is_none()
                .then(|| turn.id.attempt_id.clone()),
            attempt_id_source,
            event_id: None,
            outcome: turn.outcome.clone().into(),
            started_at: turn.started_at,
            ended_at: turn.ended_at,
            native_start: None,
            native_terminal: None,
            owner_anchor: 0,
        }),
        ..Default::default()
    };
    for id in &turn.process_message_ids {
        let (tools, cursor): (u64, Option<u64>) = connection
            .query_row_cached(
                "SELECT header_json->>'$.tool_call_count',
                        CASE WHEN transcript_kind='message' THEN position END
                   FROM ledger_entries WHERE message_id=?1",
                [id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, "inherited member unavailable"))?;
        add_message(&mut counts, tools, cursor)?;
    }
    if let Some(closing) = closing {
        let (conversation, position): (String, u64) = connection
            .query_row_cached(
                "SELECT rustx_conversation(),message_ordinal FROM ledger_entries WHERE message_id=?1",
                [closing],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|error| super::sqlite_error(&error, "native member canonical identity unavailable"))?;
        member_identity(
            &mut counts,
            &rustx_identity::MessageId::new(closing),
            position,
            |locator| {
                deferred_identity(
                    connection,
                    &rustx_identity::ConversationId::new(conversation),
                    locator,
                )
            },
        )?;
        counts.completed_response = true;
    }
    Ok(counts)
}

pub(super) fn attempt_for_message(
    connection: &Connection,
    message: &str,
    through: u64,
) -> Result<Option<String>, StoreError> {
    connection.query_row_cached(
        "SELECT CASE WHEN e.attempt_id IS NOT NULL THEN e.attempt_id WHEN e.attempt_num IS NOT NULL THEN coalesce(e.wire_conversation_id,rustx_conversation()) || '-attempt-' || e.attempt_num END FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=2 AND r.ref_key=?1 AND r.kind_code=6 AND r.wire_sequence<=?2 ORDER BY r.wire_sequence DESC LIMIT 1",
        params![message, through], |row| row.get(0),
    ).optional().map(Option::flatten).map_err(|error| super::sqlite_error(&error, error.to_string()))
}

macro_rules! latest_sequence {
    () => {
        concat!("coalesce(
                 (SELECT max(a.wire_sequence)
                  FROM entries a INDEXED BY entries_attempt_seq
                  WHERE a.conversation_id=rustx_conversation_row() AND a.wire_sequence<=?2
                    AND a.kind_code BETWEEN ", journal_key!(assistant_message_committed), " AND ", journal_key!(attempt_limit_exceeded), "
                    AND a.attempt_num=(SELECT e.attempt_num FROM event_refs r
                                       CROSS JOIN entries e INDEXED BY entries_wire
                                         ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence
                                       WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=2 AND r.ref_key=m.message_id
                                         AND r.kind_code=6 AND r.wire_sequence<=?2
                                       ORDER BY r.wire_sequence DESC LIMIT 1)),
                 (SELECT max(ar.wire_sequence)
                  FROM event_refs ar
                  WHERE ar.conversation_id=rustx_conversation_row() AND ar.scope_kind=16
                    AND ar.wire_sequence<=?2
                    AND ar.kind_code BETWEEN ", journal_key!(assistant_message_committed), " AND ", journal_key!(attempt_limit_exceeded), "
                    AND ar.ref_key=(SELECT e.attempt_id FROM event_refs r
                                    CROSS JOIN entries e INDEXED BY entries_wire
                                      ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence
                                    WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=2 AND r.ref_key=m.message_id
                                      AND r.kind_code=6 AND r.wire_sequence<=?2
                                    ORDER BY r.wire_sequence DESC LIMIT 1)))")
    };
}

pub fn latest_for_ledger(
    connection: &Connection,
    position: u64,
    through: u64,
) -> Result<Option<u64>, StoreError> {
    connection
        .query_row_cached(
            concat!(
                "SELECT ",
                latest_sequence!(),
                " FROM conversation_entries m WHERE m.message_ordinal=?1"
            ),
            params![position, through],
            |row| row.get(0),
        )
        .map_err(|error| super::sqlite_error(&error, error.to_string()))
}

pub fn message_members(
    connection: &Connection,
    message_id: &rustx_identity::MessageId,
    through: u64,
) -> Result<Option<Captured>, StoreError> {
    let ordinal: Option<u64> = connection
        .query_row_cached(
            "SELECT it.turn_ordinal FROM entries e INDEXED BY entries_message_id
             CROSS JOIN inherited_turns it ON it.conversation_id=e.conversation_id AND it.entry_id=e.id
             WHERE e.conversation_id=rustx_conversation_row() AND e.message_id=?1 AND it.turn_ordinal IS NOT NULL",
            [message_id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    if let Some(ordinal) = ordinal {
        return inherited_members(connection, ordinal).map(Some);
    }
    attempt_for_message(connection, message_id.as_str(), through)?
        .map(|attempt| {
            members(
                connection,
                &rustx_identity::AttemptId::new(attempt),
                through,
            )
        })
        .transpose()
}

pub fn at_sequence(connection: &Connection, sequence: u64) -> Result<Captured, StoreError> {
    let event = super::journal::find_event_at_sequence(connection, sequence)?;
    let attempt = event
        .as_ref()
        .and_then(owner)
        .ok_or_else(|| storage("native member event unavailable"))?;
    members(connection, attempt, sequence)
}

fn inherited_terminal_at(
    connection: &Connection,
    cut: &crate::observation::ObservationReadCut,
    transcript: u64,
) -> Result<Option<crate::observation::turn::TurnProcessView>, StoreError> {
    let reference: Option<Option<String>> = connection.query_row(
        "SELECT CASE WHEN typeof(native_reference_id)='text' AND length(CAST(native_reference_id AS BLOB))<=16 THEN native_reference_id END FROM visible_transcript WHERE position=?1 AND position<=?2 AND native_reference_kind='inherited_turn'",
        params![transcript, cut.inherited_through.get()], |row| row.get(0),
    ).optional().map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let Some(reference) = reference else {
        return Ok(None);
    };
    let reference = reference.ok_or_else(|| storage("inherited terminal ordinal unavailable"))?;
    let ordinal = reference
        .parse::<u64>()
        .ok()
        .filter(|ordinal| {
            ordinal.to_string() == reference
                && ordinal.checked_add(1).is_some_and(|display| {
                    display <= rustx_observation::content::CONTENT_SAFE_INTEGER_MAX
                })
        })
        .ok_or_else(|| storage("invalid inherited terminal ordinal"))?;
    inherited_process(
        connection,
        cut,
        ordinal,
        rustx_transcript::durable::canonical::TranscriptCursor::new(transcript),
    )
}

pub fn transcript_process(
    connection: &Connection,
    cut: &crate::observation::ObservationReadCut,
    transcript: u64,
) -> Result<Option<crate::observation::turn::TurnProcessView>, StoreError> {
    if transcript > cut.read.transcript {
        return Err(StoreError::InvalidReference(
            "member beyond native transcript cut".into(),
        ));
    }
    if transcript <= cut.inherited_through.get() && super::forks::is_fork(connection)? {
        return super::forks::process(connection, cut, transcript);
    }
    let position: Option<u64> = connection.query_row(
        "SELECT message_ordinal FROM entries WHERE conversation_id=rustx_conversation_row() AND id=?1 AND transcript_kind='message' AND message_ordinal<=?2",
        params![transcript, cut.ledger_through], |row|row.get(0),
    ).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let Some(mut position) = position else {
        if let Some(process) = inherited_terminal_at(connection, cut, transcript)? {
            return Ok(Some(process));
        }
        let sequence:Option<u64>=connection.query_row("SELECT wire_sequence FROM conversation_entries WHERE position=?1 AND transcript_kind='attempt_terminal' AND wire_sequence<=?2 AND kind_code IN (8,9,10,11)",params![transcript,cut.read.journal],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        return sequence
            .map(|sequence| {
                process_view(
                    connection,
                    cut,
                    at_sequence(connection, sequence)?,
                    Some(rustx_transcript::durable::canonical::TranscriptCursor::new(
                        transcript,
                    )),
                )
            })
            .transpose()
            .map(Option::flatten);
    };
    let role: Option<String> = connection.query_row(
        "SELECT json_extract(header_json,'$.role') FROM entries WHERE conversation_id=rustx_conversation_row() AND id=?2 AND message_ordinal=?1 AND header_journal<=?3",
        params![position, transcript, cut.read.journal], |row|row.get(0),
    ).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let role = role.ok_or_else(|| storage("native member message header unavailable"))?;
    if role == "tool" {
        let owner =
            crate::sqlite::canonical::tools::result_assistant_position(connection, position)?;
        let Some(owner) = owner else {
            return Err(storage("native Tool member owner unavailable"));
        };
        position = owner;
    } else if role != "assistant" {
        return Ok(None);
    }
    let inherited: Option<Option<u64>> = connection.query_row(
        "SELECT it.turn_ordinal FROM entries e INDEXED BY entries_message_ordinal
         CROSS JOIN inherited_turns it ON it.conversation_id=e.conversation_id AND it.entry_id=e.id
         WHERE e.conversation_id=rustx_conversation_row() AND e.message_ordinal=?1 AND it.membership_digest IS NOT NULL",
        [position], |row|row.get(0),
    ).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    if transcript <= cut.inherited_through.get() && inherited.is_none() {
        return Err(storage("inherited native member relationship absent"));
    }
    if inherited.is_some() {
        super::observation_membership::validate(connection, position)?;
    }
    let counts = if let Some(ordinal) = inherited {
        let Some(ordinal) = ordinal else {
            return Ok(None);
        };
        super::observation_turn::inherited(connection, ordinal)?;
        inherited_members(connection, ordinal)?
    } else {
        let Some(sequence) = latest_for_ledger(connection, position, cut.read.journal)? else {
            return Ok(None);
        };
        at_sequence(connection, sequence)?
    };
    process_view(connection, cut, counts, None)
}
pub fn process_view(
    connection: &Connection,
    cut: &crate::observation::ObservationReadCut,
    counts: crate::observation::AttemptMemberCounts,
    fallback: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
) -> Result<Option<crate::observation::turn::TurnProcessView>, StoreError> {
    process_view_with_failure(cut.read.transcript, counts, fallback, |terminal| {
        let event = super::journal::find_event_at_sequence(connection, terminal)?
            .ok_or_else(|| storage("native member terminal header unavailable"))?;
        Ok(terminal_failure(&event))
    })
}

fn terminal_failure(
    event: &rustx_events::types::RuntimeEventEnvelope,
) -> Option<crate::observation::failure::ViewAttemptFailure> {
    match &event.event {
        rustx_events::types::RuntimeEvent::AttemptFailed { error, .. }
            if event.attempt_id.is_some() =>
        {
            Some(crate::observation::failure::finite_attempt_failure(error).0)
        }
        _ => None,
    }
}

/// Only the same event's pre-insert builder may supply these immutable facts.
/// Historical member reads still resolve the terminal from its stored bytes.
pub fn pending_process_view(
    connection: &Connection,
    cursor: rustx_transcript::durable::canonical::TranscriptCursor,
    event: &rustx_events::types::RuntimeEventEnvelope,
) -> Result<Option<crate::observation::turn::TurnProcessView>, StoreError> {
    let attempt = event
        .attempt_id
        .as_ref()
        .ok_or_else(|| storage("native member owner absent"))?;
    let mut counts = terminal_counts(connection, attempt, event.sequence)?;
    counts.process = Some(process_event(
        event,
        None,
        attempt_start(connection, attempt, event.sequence)?,
    )?);
    process_view_with_failure(cursor.get(), counts, Some(cursor), |terminal| {
        if terminal != event.sequence {
            return Err(storage("native member terminal header unavailable"));
        }
        Ok(terminal_failure(event))
    })
}

pub(super) fn process_view_with_failure(
    through: u64,
    counts: crate::observation::AttemptMemberCounts,
    fallback: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
    failure_at: impl FnOnce(
        u64,
    ) -> Result<
        Option<crate::observation::failure::ViewAttemptFailure>,
        StoreError,
    >,
) -> Result<Option<crate::observation::turn::TurnProcessView>, StoreError> {
    use crate::reading::TurnProcessOutcome;
    let owner = counts
        .process
        .ok_or_else(|| storage("native member owner header unavailable"))?;
    if owner.attempt_id.is_none() && owner.attempt_id_source.is_none() {
        return Err(storage("native member owner identity source unavailable"));
    }
    let Some(cursor) = counts.first_cursor.or(fallback) else {
        return Ok(None);
    };
    if cursor.get() > through {
        return Err(storage("native member seat exceeds cut"));
    }
    let failure = if let (TurnProcessOutcome::Failed, Some(terminal)) =
        (&owner.outcome, owner.native_terminal)
    {
        Some(
            failure_at(terminal)?
                .ok_or_else(|| storage("native member failure header unavailable"))?,
        )
    } else {
        None
    };
    let final_identity = counts.completed_response;
    Ok(Some(crate::observation::turn::TurnProcessView {
        conversation_id: owner.conversation_id,
        attempt_id: owner.attempt_id,
        attempt_id_source: owner.attempt_id_source,
        event_id: owner.event_id,
        control_cursor: cursor.into(),
        final_message_id: final_identity.then_some(counts.final_message_id).flatten(),
        final_message_locator: final_identity
            .then_some(counts.final_message_locator)
            .flatten(),
        final_message_id_deferred: final_identity && counts.final_message_id_deferred,
        final_message_id_source: final_identity
            .then_some(counts.final_message_id_source)
            .flatten(),
        message_count: u32::try_from(
            counts
                .message_count
                .saturating_sub(u64::from(final_identity)),
        )
        .map_err(|_| storage("native member count exceeds protocol"))?,
        tool_call_count: u32::try_from(counts.tool_call_count)
            .map_err(|_| storage("native Tool count exceeds protocol"))?,
        outcome: owner.outcome,
        cancellation_reason: owner.cancellation_reason,
        failure,
        started_at: owner.started_at,
        ended_at: owner.ended_at,
    }))
}

pub fn inherited_process(
    connection: &Connection,
    cut: &crate::observation::ObservationReadCut,
    ordinal: u64,
    fallback: rustx_transcript::durable::canonical::TranscriptCursor,
) -> Result<Option<crate::observation::turn::TurnProcessView>, StoreError> {
    let header = super::observation_turn::inherited(connection, ordinal)?;
    if header.cursor != Some(fallback) {
        return Err(storage(
            "inherited terminal seat differs from native turn header",
        ));
    }
    let counts = inherited_members(connection, ordinal)?;
    let owner = counts
        .process
        .as_ref()
        .ok_or_else(|| storage("inherited terminal owner unavailable"))?;
    if owner.conversation_id != header.id.conversation_id
        || owner.attempt_id != header.id.attempt_id
        || owner.attempt_id_source != header.id.attempt_id_source
    {
        return Err(storage(
            "inherited terminal owner differs from native turn header",
        ));
    }
    if counts.completed_response
        || counts.message_count != 0
        || counts.tool_call_count != 0
        || counts.first_cursor.is_some()
    {
        return Err(storage(
            "inherited terminal-only member evidence is inconsistent",
        ));
    }
    process_view(connection, cut, counts, Some(fallback))
}

#[cfg(test)]
#[path = "observation_members_tests.rs"]
mod tests;

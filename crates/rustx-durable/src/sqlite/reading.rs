//! One transaction owns outline identity, location and bounded transcript selection.

#[cfg(test)]
mod tests;
use super::{
    Connection, ConversationStoreError, OptionalExtension,
    canonical::transcript::load_transcript_page, nonnegative, params, seq_to_i64, storage,
};
use crate::reading::{
    ConversationReadCut, ConversationTurn, ConversationTurnId, ConversationTurnPage,
    ConversationWindowAt, DurableConversationWindow, InheritedTurnOutcome, TURN_PAGE_MAX,
    TURN_PROMPT_PREVIEW_MAX, TURN_RESPONSE_PREVIEW_MAX, TurnExecution, TurnReadingProvenance,
};
use crate::sqlite::statements::FixedStatements;
use rustx_types::runtime::identity::{AttemptId, ConversationId, MessageId};

pub(super) mod attempt_facts;

pub const CUT_SQL: &str = "SELECT record,
    (SELECT id FROM entries WHERE conversation_id=rustx_conversation_row() ORDER BY id DESC)
    FROM conversations WHERE rowid=rustx_conversation_row()";

#[derive(serde::Deserialize)]
struct ConversationCoordinates {
    #[serde(rename = "event_seq")]
    next_event_sequence: i64,
    #[serde(rename = "transcript")]
    transcript_through: i64,
    #[serde(rename = "mutation")]
    reading_mutation_revision: i64,
    surface_revision: Option<i64>,
    #[serde(rename = "surface_generation")]
    surface_compaction_generation: Option<i64>,
    #[serde(rename = "transcript_count")]
    transcript_total: i64,
    parent_position: Option<i64>,
    #[serde(rename = "inbound_seq")]
    next_inbound_sequence: i64,
    #[serde(rename = "pending_count")]
    pending_observation_count: i64,
    seed: Option<InheritedCoordinates>,
}

#[derive(serde::Deserialize)]
struct InheritedCoordinates {
    #[serde(rename = "transcript")]
    inherited_transcript_through: u64,
}

pub fn cut(
    connection: &Connection,
    conversation: &ConversationId,
) -> Result<ConversationReadCut, ConversationStoreError> {
    read_cut(connection, conversation, None).map(|(cut, _)| cut)
}

pub(super) fn store_cut(
    connection: &Connection,
    store: &super::SqliteConversationStore,
) -> Result<ConversationReadCut, ConversationStoreError> {
    read_cut(
        connection,
        &store.conversation_id,
        Some(&store.conn.history_cache),
    )
    .map(|(cut, _)| cut)
}

pub(super) fn read_cut(
    connection: &Connection,
    conversation: &ConversationId,
    cache: Option<&super::history_cache::Owner>,
) -> Result<(ConversationReadCut, u64), ConversationStoreError> {
    let (coordinates, through): (String, Option<i64>) = connection
        .query_row_cached(CUT_SQL, [], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let ConversationCoordinates {
        next_event_sequence: journal,
        transcript_through: mut transcript,
        reading_mutation_revision: mutation_revision,
        surface_revision,
        surface_compaction_generation: compaction_generation,
        mut transcript_total,
        parent_position,
        next_inbound_sequence: pending_through,
        pending_observation_count: pending_total,
        seed,
    } = super::decode(&coordinates, "conversation coordinates")?;
    let inherited_through = if parent_position.is_some() {
        let (last, count) = match cache {
            Some(cache) => cache.inherited_transcript(connection)?,
            None => super::forks::transcript_bounds(connection)?,
        };
        transcript = transcript.max(last);
        transcript_total += count;
        u64::try_from(last).map_err(|error| storage(error.to_string()))?
    } else {
        seed.map_or(0, |seed| seed.inherited_transcript_through)
    };
    if surface_revision.is_some() != compaction_generation.is_some() {
        return Err(storage("read surface revision fields disagree"));
    }
    Ok((
        ConversationReadCut {
            conversation_id: conversation.clone(),
            through: nonnegative(
                through
                    .unwrap_or(0)
                    .max(transcript)
                    .max(parent_position.unwrap_or(0)),
                "read entry position",
            )?,
            journal: nonnegative(journal, "read journal")?,
            transcript: nonnegative(transcript, "read transcript")?,
            mutation_revision: nonnegative(mutation_revision, "read mutation")?,
            ledger_through: nonnegative(surface_revision.unwrap_or(0), "read canonical ledger")?,
            surface_revision: rustx_conversation::SurfaceRevision::new(nonnegative(
                surface_revision.unwrap_or(0),
                "read surface revision",
            )?),
            transcript_total: nonnegative(transcript_total, "read transcript count")?,
            pending_through: nonnegative(pending_through, "read pending frontier")?,
            pending_total: nonnegative(pending_total, "read pending count")?,
        },
        inherited_through,
    ))
}

const ENTRY_CUT_SQL: &str = "WITH conversation_entries AS NOT MATERIALIZED (
    SELECT id AS position, wire_sequence, message_ordinal, transcript_kind, transcript_rank
    FROM entries WHERE conversation_id=rustx_conversation_row())
    SELECT ?1=0 OR EXISTS(SELECT 1 FROM conversation_entries WHERE position=?1),
    CASE WHEN ?1>coalesce(record->>'$.seed.entry_start',0) AND ?1<=record->>'$.seed.entry_end'
      THEN record->>'$.seed.wire'
      ELSE coalesce((SELECT wire_sequence FROM conversation_entries WHERE position<=?1 AND wire_sequence IS NOT NULL
                       AND position>CASE WHEN ?1>record->>'$.seed.entry_end' THEN record->>'$.seed.entry_end' ELSE 0 END
                     ORDER BY position DESC LIMIT 1),
                    CASE WHEN ?1>record->>'$.seed.entry_end' THEN record->>'$.seed.wire' ELSE 0 END)
    END,
    coalesce((SELECT message_ordinal FROM conversation_entries WHERE position<=?1 AND message_ordinal IS NOT NULL ORDER BY position DESC LIMIT 1),0),
    coalesce((SELECT position FROM conversation_entries WHERE position<=?1 AND transcript_kind IS NOT NULL ORDER BY position DESC LIMIT 1),0),
    coalesce((SELECT transcript_rank FROM conversation_entries WHERE position<=?1 AND transcript_kind IS NOT NULL ORDER BY position DESC LIMIT 1),0)
    FROM conversations WHERE rowid=rustx_conversation_row()";

const FORK_ENTRY_CUT_SQL: &str = "WITH segments(id, through) AS (
        SELECT rustx_conversation_row(), ?1
        UNION ALL SELECT id, min(through, ?1) FROM temp.fork_chain
    )
    SELECT ?1=0 OR EXISTS(SELECT 1 FROM main.conversation_entries WHERE position=?1)
    OR EXISTS(SELECT 1 FROM temp.fork_terminals WHERE id=?1)
    OR EXISTS(SELECT 1 FROM temp.fork_entries WHERE id=?1),
    coalesce((SELECT wire_sequence FROM main.conversation_entries WHERE position<=?1 AND wire_sequence IS NOT NULL ORDER BY position DESC LIMIT 1),0),
    coalesce((SELECT message_ordinal FROM main.entries WHERE id=(
        SELECT max((SELECT e.id FROM main.entries e INDEXED BY entries_by_conversation
                    WHERE e.conversation_id=s.id AND e.id<=s.through AND e.message_ordinal IS NOT NULL
                    ORDER BY e.id DESC LIMIT 1)) FROM segments s)),0),
    coalesce(max(position),0), coalesce(max(transcript_rank),0)
    FROM (SELECT position,transcript_rank FROM visible_transcript WHERE position<=?1 ORDER BY position DESC LIMIT 1)";

pub(super) fn at_entry(
    connection: &Connection,
    actual: &ConversationReadCut,
    requested: &crate::reading::EntryReadCut,
) -> Result<ConversationReadCut, ConversationStoreError> {
    let expired = ConversationStoreError::ObservationCutExpired;
    if requested.conversation_id != actual.conversation_id || requested.through > actual.through {
        return Err(expired);
    }
    let mut read = actual.clone();
    read.mutation_revision = 0;
    read.pending_through = 0;
    read.pending_total = 0;
    if requested.through == actual.through {
        return Ok(read);
    }
    let through = seq_to_i64(requested.through)?;
    let fork = super::forks::is_fork(connection)?;
    let sql = if fork {
        FORK_ENTRY_CUT_SQL
    } else {
        ENTRY_CUT_SQL
    };
    let (exists, journal, ledger, transcript, total): (bool, u64, u64, u64, u64) = connection
        .query_row_cached(sql, [through], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .map_err(|error| super::sqlite_error(&error, "read entry cut"))?;
    if !exists {
        return Err(expired);
    }
    let (placed, shared): (bool, bool) = connection
        .query_row_cached(
            "SELECT l.header_journal<=?2, r.header_journal IS l.header_journal
             FROM entries l LEFT JOIN entries r
             ON r.conversation_id=l.conversation_id AND r.message_ordinal=l.message_ordinal+1
             WHERE l.conversation_id=rustx_conversation_row() AND l.message_ordinal=?1",
            params![ledger, journal],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| super::sqlite_error(&error, "read entry placement"))?
        .unwrap_or((true, false));
    if !placed
        || ((fork || shared)
            && super::canonical::whole_ledger_prefix(connection, ledger)? != ledger)
    {
        return Err(expired);
    }
    read.through = requested.through;
    read.journal = journal;
    read.ledger_through = ledger;
    read.surface_revision = rustx_conversation::SurfaceRevision::new(ledger);
    read.transcript = transcript;
    read.transcript_total = total;
    Ok(read)
}

pub fn window_cut(
    connection: &Connection,
    conversation: &ConversationId,
    at: &ConversationWindowAt,
) -> Result<(ConversationReadCut, u64), ConversationStoreError> {
    let expected = match at {
        ConversationWindowAt::Latest => None,
        ConversationWindowAt::Older { cut, .. }
        | ConversationWindowAt::Message { cut, .. }
        | ConversationWindowAt::Canonical { cut, .. } => cut.as_ref(),
        ConversationWindowAt::Newer { cut, .. }
        | ConversationWindowAt::Turn { cut, .. }
        | ConversationWindowAt::TurnOrdinal { cut, .. } => Some(cut),
    };

    committed_prefix(connection, conversation, expected)
}

pub(super) fn matches_entry(
    connection: &Connection,
    actual: &ConversationReadCut,
    requested: &ConversationReadCut,
) -> Result<bool, ConversationStoreError> {
    let entry = at_entry(connection, actual, &requested.entry_cut())?;
    Ok(requested.journal == entry.journal
        && requested.ledger_through == entry.ledger_through
        && requested.surface_revision == entry.surface_revision
        && requested.transcript == entry.transcript
        && requested.transcript_total == entry.transcript_total)
}

pub(super) fn committed_prefix(
    connection: &Connection,
    conversation: &ConversationId,
    expected: Option<&ConversationReadCut>,
) -> Result<(ConversationReadCut, u64), ConversationStoreError> {
    let (actual, inherited) = read_cut(connection, conversation, None)?;
    if let Some(expected) = expected
        && (!expected.reconstructible_immutable_from(&actual)
            || !matches_entry(connection, &actual, expected)?)
    {
        return Err(ConversationStoreError::InvalidReference(
            "stale conversation read cut; reload the turn outline".into(),
        ));
    }
    Ok((expected.cloned().unwrap_or(actual), inherited))
}

const OWNERS: &str = concat!(
    "WITH owners AS (
    SELECT 0 AS source, p.provenance_ordinal AS ordering
    FROM document_revisions p WHERE p.kind='turn_provenance' AND p.scope=rustx_conversation_row()
    UNION ALL
    SELECT 1,wire_sequence
    FROM entries INDEXED BY entries_journal_kind_idx
    WHERE conversation_id=rustx_conversation_row() AND wire_sequence<=?1 AND ",
    "event_kind_key",
    "=x'0002'",
    "
) "
);

fn location(
    connection: &Connection,
    id: &ConversationTurnId,
    inherited: Option<&TurnReadingProvenance>,
    cut: &ConversationReadCut,
) -> Result<Option<u64>, ConversationStoreError> {
    let position: Option<i64> = if let Some(turn) = inherited {
        if turn.process_message_ids.is_empty() {
            connection.query_row("SELECT t.position FROM document_revisions p JOIN conversation_entries t ON t.transcript_kind='inherited_turn' AND CAST(t.record->>'$.provenance_id' AS TEXT)=CAST(p.provenance_ordinal AS TEXT) WHERE p.kind='turn_provenance' AND p.scope=rustx_conversation_row() AND json_extract(p.provenance_payload,'$.id.conversation_id')=?1 AND json_extract(p.provenance_payload,'$.id.attempt_id')=?2 AND t.position<=?3",params![id.conversation_id.as_str(),id.attempt_id.as_str(),cut.transcript],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?
        } else {
            connection.query_row("SELECT MIN(t.position) FROM json_each(?1) m CROSS JOIN conversation_entries t ON t.transcript_kind='message' AND t.message_id=m.value WHERE t.position<=?2",params![super::encode(&turn.process_message_ids,"turn members")?,cut.transcript],|row|row.get(0)).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?
        }
    } else {
        let mut earliest = None;
        for kind in [
            "assistant_message_committed",
            "attempt_completed",
            "attempt_cancelled",
            "attempt_failed",
            "attempt_timed_out",
            "attempt_limit_exceeded",
        ] {
            let fact:Option<(String,Option<String>)>=connection.query_row(concat!("SELECT event_id,event_message_id FROM entries INDEXED BY entries_journal_attempt_kind_idx WHERE conversation_id=rustx_conversation_row() AND attempt_key = ", crate::sqlite::event_owner_key::attempt_parameter!("?1"), " AND event_kind_key=?2 AND wire_sequence<=?3 ORDER BY wire_sequence LIMIT 1"),params![id.attempt_id.as_str(),super::event_kind_key::parameter(kind),cut.journal],|row|Ok((row.get(0)?,row.get(1)?))).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
            if let Some((event_id, message_id)) = fact {
                let (reference_kind, reference_id) = message_id
                    .as_deref()
                    .map_or(("attempt_terminal", event_id.as_str()), |id| {
                        ("message", id)
                    });
                let cursor = super::canonical::ledger::load_transcript_reference(
                    connection,
                    reference_kind,
                    reference_id,
                )?
                .map(crate::TranscriptCursor::get)
                .filter(|cursor| *cursor <= cut.transcript)
                .map(seq_to_i64)
                .transpose()?;
                if let Some(cursor) = cursor {
                    earliest = Some(earliest.map_or(cursor, |previous: i64| previous.min(cursor)));
                }
            }
        }
        earliest
    };
    position
        .map(|position| nonnegative(position, "turn position"))
        .transpose()
}

fn message_preview(
    connection: &Connection,
    message_id: &MessageId,
    limit: usize,
) -> Result<String, ConversationStoreError> {
    let position: u64 = connection
        .query_row_cached(
            "SELECT message_ordinal FROM ledger_entries WHERE message_id=?1",
            [message_id.as_str()],
            |row| row.get(0),
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, "native turn preview position unavailable")
        })?;
    super::observation_turn::preview(connection, position, limit)
}

/// Only human messages and delegated Agent tasks can open a Turn. Context records
/// and runtime/external notifications remain ineligible in every lineage.
pub const OPENING_PROMPT_FILTER: &str = "json_extract(l.header_json,'$.opening_prompt')=1";

#[must_use]
pub fn local_prompt_sql() -> String {
    adoption_prompt_sql(OPENING_PROMPT_FILTER)
}

fn adoption_prompt_sql(eligible: &str) -> String {
    format!(
        concat!(
            concat!(
                "WITH adoptions AS MATERIALIZED (
         SELECT wire_sequence,event_json FROM entries INDEXED BY entries_journal_attempt_kind_idx
         WHERE conversation_id=rustx_conversation_row() AND attempt_key = ",
                crate::sqlite::event_owner_key::attempt_parameter!("?1"),
                " AND event_kind_key=x'0001' AND wire_sequence<=?3
         UNION ALL
         SELECT wire_sequence,event_json FROM entries INDEXED BY entries_journal_attempt_kind_idx
         WHERE conversation_id=rustx_conversation_row() AND attempt_key IS NULL AND event_kind_key=x'0001' AND wire_sequence<?2
           AND wire_sequence>(SELECT COALESCE(MAX(wire_sequence),0) FROM entries INDEXED BY entries_journal_kind_idx
             WHERE conversation_id=rustx_conversation_row() AND wire_sequence<?2 AND "
            ),
            "event_kind_key",
            "=x'0002'",
            ")
        )
        SELECT m.value FROM adoptions e CROSS JOIN json_each(e.event_json,'$.event.message_ids') m
        CROSS JOIN conversation_entries l ON l.message_id=m.value
        WHERE {eligible}
        ORDER BY e.wire_sequence,CAST(m.key AS INTEGER) LIMIT 1"
        ),
        eligible = eligible
    )
}

pub fn attempt_prompt(
    connection: &Connection,
    attempt: &AttemptId,
    through: u64,
) -> Result<Option<MessageId>, ConversationStoreError> {
    let started:Option<i64>=connection.query_row_cached(concat!("SELECT wire_sequence FROM entries INDEXED BY entries_journal_attempt_kind_idx WHERE conversation_id=rustx_conversation_row() AND attempt_key = ", crate::sqlite::event_owner_key::attempt_parameter!("?1"), " AND wire_sequence<=?2 AND event_kind_key=x'0002' ORDER BY wire_sequence LIMIT 1"),params![attempt.as_str(),seq_to_i64(through)?],|row|row.get(0)).optional().map_err(|e|storage(e.to_string()))?;
    let Some(sequence) = started else {
        return Ok(None);
    };
    // Native C captures ordinary_user and opening_preview outside optional
    // presentation savepoints. Their exact Unicode-text eligibility plus the
    // original source excludes notices, Context and text-free media. Retry and
    // lineage must not depend on a generated display header or its preview.
    connection.prepare_cached(&adoption_prompt_sql(
        "l.ordinary_user=1 AND l.opening_preview IS NOT NULL AND (json_extract(l.message_json,'$.source')='human' OR json_type(l.message_json,'$.source.agent')='object')",
    )).map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?
        .query_row(params![attempt.as_str(),sequence,seq_to_i64(through)?], |row| row.get::<_,String>(0))
        .optional().map(|id|id.map(MessageId::new)).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))
}

fn local_prompt(
    connection: &Connection,
    attempt: &AttemptId,
    start: i64,
    through: u64,
) -> Result<Option<(MessageId, String)>, ConversationStoreError> {
    let mut statement = connection
        .prepare_cached(&local_prompt_sql())
        .map_err(|error| crate::sqlite::sqlite_error(&error, format!("turn prompt: {error}")))?;
    let ids = statement
        .query_map(
            params![attempt.as_str(), start, seq_to_i64(through)?],
            |row| row.get::<_, String>(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, format!("turn prompt: {error}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| storage(format!("turn prompt: {error}")))?;
    for id in ids.into_iter().map(MessageId::new) {
        let preview = message_preview(connection, &id, TURN_PROMPT_PREVIEW_MAX)?;
        if !preview.is_empty() {
            return Ok(Some((id, preview)));
        }
    }
    Ok(None)
}

fn final_response(
    connection: &Connection,
    members: impl Iterator<Item = MessageId>,
) -> Result<String, ConversationStoreError> {
    for id in members {
        let preview = message_preview(connection, &id, TURN_RESPONSE_PREVIEW_MAX)?;
        if !preview.is_empty() {
            return Ok(preview);
        }
    }
    Ok(String::new())
}

fn local_previews(
    connection: &Connection,
    attempt: &AttemptId,
    start: i64,
    cut: &ConversationReadCut,
) -> Result<(String, String), ConversationStoreError> {
    let prompt = local_prompt(connection, attempt, start, cut.journal)?
        .map_or_default(|(_, preview)| preview);
    let settled: bool = connection
        .query_row(
            concat!("SELECT EXISTS(SELECT 1 FROM entries INDEXED BY entries_journal_attempt_kind_idx WHERE conversation_id=rustx_conversation_row() AND attempt_key = ", crate::sqlite::event_owner_key::attempt_parameter!("?1"), " AND wire_sequence<=?2
             AND event_kind_key IN (x'0008','attempt_cancelled','attempt_failed','attempt_timed_out','attempt_limit_exceeded'))"),
            params![attempt.as_str(), seq_to_i64(cut.journal)?],
            |row| row.get(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error,format!("turn settlement: {error}")))?;
    if !settled {
        return Ok((prompt, String::new()));
    }
    let mut statement = connection
        .prepare_cached(
            concat!("SELECT event_message_id FROM entries INDEXED BY entries_journal_attempt_kind_idx
             WHERE conversation_id=rustx_conversation_row() AND attempt_key = ", crate::sqlite::event_owner_key::attempt_parameter!("?1"), " AND wire_sequence<=?2 AND event_kind_key=x'0006'
             AND EXISTS(SELECT 1 FROM conversation_entries h WHERE h.message_id=event_message_id AND json_extract(h.header_json,'$.has_text_preview')=1)
             ORDER BY wire_sequence DESC LIMIT 1"),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error,format!("turn response: {error}")))?;
    let members = statement
        .query_map(params![attempt.as_str(), seq_to_i64(cut.journal)?], |row| {
            row.get::<_, String>(0)
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, format!("turn response: {error}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| storage(format!("turn response: {error}")))?;
    Ok((
        prompt,
        final_response(connection, members.into_iter().map(MessageId::new))?,
    ))
}

fn inherited_previews(
    connection: &Connection,
    turn: &TurnReadingProvenance,
) -> Result<(String, String), ConversationStoreError> {
    let responses = super::provenance::selected_responses(connection, &turn.process_message_ids)?;
    let inputs: Vec<_> = turn
        .prompt_message_id
        .iter()
        .cloned()
        .chain(
            responses
                .into_iter()
                .filter(|response| {
                    response.origin.conversation_id == turn.id.conversation_id
                        && response.origin.attempt_id == turn.id.attempt_id
                })
                .filter_map(|response| response.retry_message_id),
        )
        .collect();
    let mut statement = connection
        .prepare_cached(&format!(
            "SELECT l.message_id FROM json_each(?1) i CROSS JOIN ledger_entries l ON l.message_id=i.value
             WHERE {OPENING_PROMPT_FILTER} ORDER BY l.message_ordinal"
        ))
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("inherited prompt owners: {error}"))
        })?;
    let inputs = statement
        .query_map(
            params![super::encode(&inputs, "inherited prompt owners")?],
            |row| row.get::<_, String>(0),
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("inherited prompt owners: {error}"))
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| storage(format!("inherited prompt owners: {error}")))?;
    let mut prompt = String::new();
    for id in inputs {
        prompt = message_preview(connection, &MessageId::new(id), TURN_PROMPT_PREVIEW_MAX)?;
        if !prompt.is_empty() {
            break;
        }
    }
    let response = if matches!(turn.outcome, InheritedTurnOutcome::IncompleteAtCut) {
        String::new()
    } else {
        final_response(connection, turn.process_message_ids.iter().rev().cloned())?
    };
    Ok((prompt, response))
}

pub fn index_inherited_turn(
    connection: &Connection,
    ordinal: i64,
    turn: &TurnReadingProvenance,
) -> Result<(), ConversationStoreError> {
    let conversation = turn.id.conversation_id.clone();
    let mut native = cut(connection, &conversation)?;
    native.conversation_id = conversation;
    let cursor = location(connection, &turn.id, Some(turn), &native)?;
    let (prompt, response) = inherited_previews(connection, turn)?;
    let header = ConversationTurn {
        id: turn.id.clone(),
        ordinal: usize::try_from(ordinal).map_err(|error| storage(error.to_string()))? + 1,
        cursor: cursor.map(crate::TranscriptCursor::new),
        prompt,
        response,
    };
    super::provenance::write_turn_header(
        connection,
        ordinal,
        super::provenance::TurnHeaderKind::Native,
        &header,
    )
}
fn inherited_turn_header(
    connection: &Connection,
    ordinal: i64,
) -> Result<ConversationTurn, ConversationStoreError> {
    let header: ConversationTurn = super::provenance::read_turn_header(
        connection,
        ordinal,
        super::provenance::TurnHeaderKind::Native,
    )?;
    if header.ordinal
        != usize::try_from(ordinal).map_err(|_| storage("turn ordinal exhausted"))? + 1
    {
        return Err(storage("inherited turn header ordinal differs"));
    }
    super::provenance::validate_turn_cursor(connection, header.cursor)?;
    Ok(header)
}
pub(super) fn fork_turn_header(
    connection: &Connection,
    turn: &TurnReadingProvenance,
    ordinal: usize,
    cut: &ConversationReadCut,
) -> Result<ConversationTurn, ConversationStoreError> {
    let message = |id: &MessageId, prompt: bool| {
        connection
            .query_row_cached(
                "SELECT id,transcript_kind='message',message_ordinal FROM temp.fork_entries
                 WHERE message_id=?1 AND (NOT ?2 OR json_extract(header_json,'$.opening_prompt')=1)",
                params![id.as_str(), prompt],
                |row| {
                    Ok((
                        row.get::<_, u64>(0)?,
                        row.get::<_, Option<bool>>(1)?.unwrap_or(false),
                        row.get::<_, u64>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(|error| super::sqlite_error(&error, "read inherited turn message"))
    };
    let prompt = turn
        .prompt_message_id
        .as_ref()
        .map(|id| message(id, true))
        .transpose()?
        .flatten()
        .map(|(_, _, ledger)| {
            super::observation_turn::preview(connection, ledger, TURN_PROMPT_PREVIEW_MAX)
        })
        .transpose()?
        .unwrap_or_default();
    let mut cursor: Option<u64> = None;
    let mut response = String::new();
    for id in turn.process_message_ids.iter().rev() {
        let Some((position, visible, ledger)) = message(id, false)? else {
            return Err(storage("inherited turn member unavailable"));
        };
        if visible && position <= cut.transcript {
            cursor = Some(cursor.map_or(position, |old| old.min(position)));
        }
        if response.is_empty() && turn.outcome != InheritedTurnOutcome::IncompleteAtCut {
            response =
                super::observation_turn::preview(connection, ledger, TURN_RESPONSE_PREVIEW_MAX)?;
        }
    }
    if turn.process_message_ids.is_empty() {
        cursor = connection.query_row_cached(
            "SELECT id FROM temp.fork_terminals WHERE conversation=?1 AND attempt=?2 AND id<=?3",
            params![turn.id.conversation_id.as_str(), turn.id.attempt_id.as_str(), cut.transcript],
            |row| row.get(0),
        ).optional().map_err(|error| super::sqlite_error(&error, "read inherited turn location"))?;
    }
    Ok(ConversationTurn {
        id: turn.id.clone(),
        ordinal,
        cursor: cursor.map(crate::TranscriptCursor::new),
        prompt,
        response,
    })
}

pub fn turns(
    connection: &Connection,
    conversation: &ConversationId,
    offset: usize,
    limit: usize,
) -> Result<ConversationTurnPage, ConversationStoreError> {
    if limit == 0 || limit > TURN_PAGE_MAX {
        return Err(storage("turn page limit must be between 1 and 64"));
    }
    let cut = cut(connection, conversation)?;
    let fork = super::forks::history(connection)?;
    let fork_turns = fork
        .as_ref()
        .map_or(&[][..], |parent| parent.turns.as_slice());
    let inherited_count = super::provenance::turn_count(connection)?;
    let (total, count, first, last): (usize,i64,Option<i64>,Option<i64>) = connection
        .query_row(
            &format!("{OWNERS}SELECT COUNT(*),COALESCE(SUM(source=0),0),MIN(CASE WHEN source=0 THEN ordering END),MAX(CASE WHEN source=0 THEN ordering END) FROM owners"),
            [seq_to_i64(cut.journal)?],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    if count != inherited_count || (count > 0 && (first != Some(0) || last != Some(count - 1))) {
        return Err(storage("inconsistent inherited Turn directory metadata"));
    }
    let total = total + fork_turns.len();
    let offset = offset.min(total.saturating_sub(1) / limit * limit);
    let mut turns = fork_turns
        .iter()
        .enumerate()
        .skip(offset)
        .take(limit)
        .map(|(index, turn)| fork_turn_header(connection, turn, index + 1, &cut))
        .collect::<Result<Vec<_>, _>>()?;
    let local_offset = offset.saturating_sub(fork_turns.len());
    let local_limit = limit - turns.len();
    let mut statement = connection
        .prepare(&format!(
            "{OWNERS}SELECT source,ordering FROM owners ORDER BY source,ordering LIMIT ?2 OFFSET ?3"
        ))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let rows = statement
        .query_map(
            params![seq_to_i64(cut.journal)?, local_limit, local_offset],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let local_start = offset + turns.len();
    for (index, row) in rows.enumerate() {
        let (source, start) = row.map_err(|error| storage(error.to_string()))?;
        if source == 0 {
            let mut header = inherited_turn_header(connection, start)?;
            header.ordinal = local_start + index + 1;
            if header
                .cursor
                .is_some_and(|cursor| cursor.get() > cut.transcript)
            {
                header.cursor = None;
            }
            turns.push(header);
            continue;
        }
        let inherited: Option<TurnReadingProvenance> = None;
        let id = if let Some(turn) = &inherited {
            turn.id.clone()
        } else {
            connection
                .query_row(
                    "SELECT wire_conversation_id,attempt_id FROM conversation_entries WHERE wire_sequence=?1",
                    [start],
                    |row| {
                        Ok(ConversationTurnId {
                            conversation_id: ConversationId::new(row.get::<_, String>(0)?),
                            attempt_id: AttemptId::new(row.get::<_, String>(1)?),
                        })
                    },
                )
                .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        };
        let cursor = location(connection, &id, inherited.as_ref(), &cut)?;
        let (prompt, response) = match inherited.as_ref() {
            Some(inherited) => inherited_previews(connection, inherited)?,
            None => local_previews(connection, &id.attempt_id, start, &cut)?,
        };
        turns.push(ConversationTurn {
            id,
            ordinal: local_start + index + 1,
            cursor: cursor.map(crate::TranscriptCursor::new),
            prompt,
            response,
        });
    }
    Ok(ConversationTurnPage {
        cut,
        total,
        offset,
        turns,
    })
}

fn message_location(
    connection: &Connection,
    id: &MessageId,
    cut: &ConversationReadCut,
) -> Result<u64, ConversationStoreError> {
    let cursor: Option<i64> = connection.query_row(
        "SELECT position FROM ledger_entries WHERE message_id=?1 AND transcript_kind='message' AND position<=?2",
        params![id.as_str(),seq_to_i64(cut.transcript)?], |row| row.get(0),
    ).optional().map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let cursor = cursor.ok_or_else(|| {
        ConversationStoreError::InvalidReference(
            "message is absent from this Conversation read cut".into(),
        )
    })?;
    nonnegative(cursor, "message location")
}

/// Select forward from one authoritative position without reading its prefix.
pub fn forward_window_before(
    connection: &Connection,
    cursor: u64,
    cut: &ConversationReadCut,
    limit: usize,
) -> Result<crate::TranscriptCursor, ConversationStoreError> {
    let last: i64 = connection.query_row(
        "SELECT MAX(position) FROM (SELECT position FROM visible_transcript WHERE position>=?1 AND position<=?3 ORDER BY position LIMIT ?2)",
        params![seq_to_i64(cursor)?,limit,seq_to_i64(cut.transcript)?], |row| row.get(0),
    ).map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    Ok(crate::TranscriptCursor::new(
        nonnegative(last, "target window")? + 1,
    ))
}
fn require_message_target(
    page: &crate::TranscriptPage,
    id: &MessageId,
    cursor: Option<crate::TranscriptCursor>,
) -> Result<(), ConversationStoreError> {
    if page.entries.iter().any(|entry| Some(entry.cursor) == cursor
        && matches!(&entry.item, crate::TranscriptItem::Message { message } if message.id() == id)) {
        Ok(())
    } else {
        Err(ConversationStoreError::InvalidReference(
            "message is not readable at its native transcript position".into(),
        ))
    }
}
pub struct WindowSelection {
    pub inherited_through: u64,
    pub observed_target: Option<crate::observation::turn::ObservedTurnIdentity>,
    pub cut: ConversationReadCut,
    pub before: Option<crate::TranscriptCursor>,
    pub target: Option<ConversationTurnId>,
    pub target_cursor: Option<crate::TranscriptCursor>,
}
pub fn select_window(
    connection: &Connection,
    conversation: &ConversationId,
    at: &ConversationWindowAt,
    limit: usize,
) -> Result<WindowSelection, ConversationStoreError> {
    let (cut, inherited_through) = window_cut(connection, conversation, at)?;
    let mut target = None;
    let mut observed_target = None;
    let mut target_cursor = None;
    let before = match at {
        ConversationWindowAt::Latest => None,
        ConversationWindowAt::Older { before, .. } => Some(*before),
        ConversationWindowAt::Canonical { locator, .. } => {
            let ledger = crate::sqlite::content::canonical_position(connection, locator)?;
            if ledger > cut.ledger_through {
                return Err(ConversationStoreError::InvalidReference(
                    "canonical locator is outside native cut".into(),
                ));
            }
            let cursor:Option<u64>=connection.query_row("SELECT CASE WHEN transcript_kind='message' THEN position END FROM ledger_entries WHERE message_ordinal=?1 AND transcript_kind='message' AND position<=?2",params![ledger,cut.transcript],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?.flatten();
            let cursor = cursor.ok_or_else(|| {
                ConversationStoreError::InvalidReference(
                    "canonical locator has no visible native position".into(),
                )
            })?;
            target_cursor = Some(crate::TranscriptCursor::new(cursor));
            Some(forward_window_before(connection, cursor, &cut, limit)?)
        }
        ConversationWindowAt::Message { id, .. } => {
            let cursor = message_location(connection, id, &cut)?;
            target_cursor = Some(crate::TranscriptCursor::new(cursor));
            Some(forward_window_before(connection, cursor, &cut, limit)?)
        }
        ConversationWindowAt::Newer { after, .. } => {
            let last: Option<i64> = connection.query_row(
                "SELECT MAX(position) FROM (SELECT position FROM visible_transcript WHERE position>?1 AND position<=?3 ORDER BY position LIMIT ?2)",
                params![seq_to_i64(after.get())?,limit,seq_to_i64(cut.transcript)?], |row| row.get(0),
            ).map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
            Some(crate::TranscriptCursor::new(
                last.map_or(after.get(), |last| {
                    u64::try_from(last).expect("nonnegative transcript")
                }) + 1,
            ))
        }
        ConversationWindowAt::Turn { id, .. } => {
            let header = super::observation_turn::by_identity(connection, conversation, &cut, id)?;
            let cursor = header.cursor.ok_or_else(|| {
                ConversationStoreError::InvalidReference(
                    "turn has no published transcript location yet".into(),
                )
            })?;
            target = Some(id.clone());
            observed_target = Some(header.id);
            target_cursor = Some(cursor);
            Some(forward_window_before(
                connection,
                cursor.get(),
                &cut,
                limit,
            )?)
        }
        ConversationWindowAt::TurnOrdinal { ordinal, .. } => {
            let header =
                super::observation_turn::selected(connection, conversation, &cut, *ordinal)?;
            let cursor = header.cursor.ok_or_else(|| {
                ConversationStoreError::InvalidReference(
                    "turn has no published transcript location yet".into(),
                )
            })?;
            observed_target = Some(header.id);
            target_cursor = Some(cursor);
            Some(forward_window_before(
                connection,
                cursor.get(),
                &cut,
                limit,
            )?)
        }
    };
    Ok(WindowSelection {
        inherited_through,
        observed_target,
        cut,
        before,
        target,
        target_cursor,
    })
}

pub fn window(
    connection: &Connection,
    conversation: &ConversationId,
    at: &ConversationWindowAt,
    limit: usize,
) -> Result<DurableConversationWindow, ConversationStoreError> {
    if limit == 0 || limit > TURN_PAGE_MAX {
        return Err(storage("conversation window limit must be 1 to 64"));
    }
    let WindowSelection {
        inherited_through: _,
        observed_target: _,
        cut,
        before,
        target,
        target_cursor,
    } = select_window(connection, conversation, at, limit)?;
    let upper = crate::TranscriptCursor::new(cut.transcript + 1);
    let mut page = load_transcript_page(
        connection,
        Some(before.map_or(upper, |before| before.min(upper))),
        limit,
    )?;
    bound_tool_results(connection, &mut page, &cut)?;
    let fetched = page.entries.len();
    if let ConversationWindowAt::Newer { after, .. } = at {
        page.entries
            .retain(|entry| entry.cursor.get() > after.get());
    }
    if let Some(cursor) = target_cursor {
        page.entries.retain(|entry| entry.cursor >= cursor);
    }
    if let ConversationWindowAt::Message { id, .. } = at {
        require_message_target(&page, id, target_cursor)?;
    }
    if page.entries.len() < fetched
        && let Some(first) = page.entries.first()
    {
        page.next_cursor = Some(first.cursor);
    }
    let newer_cursor = newer_cursor(
        connection,
        &cut,
        page.entries.last().map(|entry| entry.cursor),
    )?;
    Ok(DurableConversationWindow {
        cut,
        page,
        newer_cursor,
        target,
        target_cursor,
    })
}

pub(super) fn newer_cursor(
    connection: &Connection,
    cut: &ConversationReadCut,
    last: Option<crate::TranscriptCursor>,
) -> Result<Option<crate::TranscriptCursor>, ConversationStoreError> {
    let Some(cursor) = last.filter(|cursor| cursor.get() < cut.transcript) else {
        return Ok(None);
    };
    let newer: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM visible_transcript WHERE position>?1 AND position<=?2)",
            params![seq_to_i64(cursor.get())?, seq_to_i64(cut.transcript)?],
            |row| row.get(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    Ok(newer.then_some(cursor))
}

fn bound_tool_results(
    connection: &Connection,
    page: &mut crate::TranscriptPage,
    cut: &ConversationReadCut,
) -> Result<(), ConversationStoreError> {
    for entry in &mut page.entries {
        for tool in &mut entry.tool_calls {
            let position = super::canonical::tools::result_transcript(
                connection,
                &tool.message_id,
                tool.block_index,
            )?;
            if position.is_some_and(|(_, position)| position > cut.transcript) {
                tool.result = None;
            }
        }
    }
    Ok(())
}

fn turn_execution(
    connection: &Connection,
    conversation: &ConversationId,
    attempt: &AttemptId,
    through: u64,
    prefix: &mut super::request::input::VerifiedPrefix,
) -> Result<TurnExecution, ConversationStoreError> {
    use rustx_types::events::types::{RuntimeEvent as E, RuntimeEventEnvelope};
    use rustx_types::model::finish::ModelFinishReason;
    let mut execution = TurnExecution::default();
    let mut activity = crate::response::timing::ActivityFold::default();
    let mut boundary: Option<(
        rustx_types::runtime::identity::RequestId,
        Option<rustx_types::model::types::ModelUsage>,
    )> = None;
    let mut closing = false;
    let mut statement = connection
        .prepare_cached(&attempt_facts::EXECUTION)
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let rows = statement
        .query_map(params![attempt.as_str(), seq_to_i64(through)?], |row| {
            row.get::<_, String>(0)
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    for json in rows {
        let event: RuntimeEventEnvelope = super::decode(
            &json.map_err(|error| storage(error.to_string()))?,
            "turn execution fact",
        )?;
        match event.event {
            E::TurnStarted => execution.steps += 1,
            E::ModelRequestStarted { request_id, .. } => {
                execution.model_requests += 1;
                boundary = Some((request_id, None));
            }
            E::ModelRequestCompleted {
                request_id,
                usage,
                generation,
                ..
            }
            | E::ModelRequestFailed {
                request_id,
                usage,
                generation,
                ..
            } => {
                activity.request(generation.as_ref(), usage.as_ref());
                if let Some(usage) = usage {
                    execution.requests_with_usage += 1;
                    crate::response::add_usage(&mut execution.reported_usage, &usage);
                    if let Some((current, reading)) = &mut boundary
                        && *current == request_id
                    {
                        *reading = Some(usage);
                    }
                }
            }
            E::ToolExecutionStarted { tool_call_id, .. } => {
                activity.tool_started(attempt.clone(), tool_call_id, event.timestamp);
            }
            E::ToolExecutionCompleted { tool_call_id, .. }
            | E::ToolExecutionFailed { tool_call_id, .. } => {
                activity.tool_settled(attempt.clone(), tool_call_id, event.timestamp);
            }
            E::CompactionStarted { .. } | E::CompactionCompleted { .. } => boundary = None,
            E::AssistantMessageCommitted { .. } => closing = true,
            E::AttemptCompleted {
                finish_reason: ModelFinishReason::Stop | ModelFinishReason::Refusal,
                ..
            } => execution.completed_response = closing,
            _ => {}
        }
    }
    activity.record(&mut execution);
    if let Some((request, Some(usage))) = boundary {
        let stored = super::request::snapshot::read_frozen(connection, conversation, &request)?;
        let (metadata, _) = stored.select(
            connection,
            conversation,
            super::request::input::Selection::Verify(prefix),
        )?;
        execution.occupancy = crate::context_resources::measure(&usage, &metadata)?;
    }
    Ok(execution)
}

/// Lineage carries immutable summaries and member references, never executable facts.
pub fn inherited_turns(
    connection: &Connection,
) -> Result<Vec<crate::reading::TurnReadingProvenance>, ConversationStoreError> {
    super::provenance::turns(connection)
}

pub fn lineage_turns(
    connection: &Connection,
    conversation: &ConversationId,
    through: u64,
) -> Result<Vec<crate::reading::TurnReadingProvenance>, ConversationStoreError> {
    use rustx_types::events::types::{RuntimeEvent, RuntimeEventEnvelope};
    let mut turns = inherited_turns(connection)?;
    let mut prefix = super::request::input::VerifiedPrefix::default();
    let mut statement = connection.prepare("SELECT event_json,wire_sequence FROM conversation_entries WHERE wire_sequence<=?1 AND event_kind='attempt_started' ORDER BY wire_sequence").map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let starts = statement
        .query_map([seq_to_i64(through)?], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| storage(error.to_string()))?;
    for (json, sequence) in starts {
        let start: RuntimeEventEnvelope = super::decode(&json, "turn start")?;
        let id = start
            .attempt_id
            .ok_or_else(|| storage("Attempt start has no identity"))?;
        let mut turn = TurnReadingProvenance {
            id: ConversationTurnId {
                conversation_id: conversation.clone(),
                attempt_id: id.clone(),
            },
            process_message_ids: Vec::new(),
            preceding_message_id: None,
            prompt_message_id: local_prompt(connection, &id, sequence, through)?.map(|(id, _)| id),
            outcome: InheritedTurnOutcome::IncompleteAtCut,
            started_at: Some(start.timestamp),
            ended_at: None,
            execution: Some(turn_execution(
                connection,
                conversation,
                &id,
                through,
                &mut prefix,
            )?),
        };
        let mut facts = connection
            .prepare_cached(&attempt_facts::LINEAGE)
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let events = facts
            .query_map(params![id.as_str(), seq_to_i64(through)?], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        for json in events {
            let event: RuntimeEventEnvelope = super::decode(
                &json.map_err(|error| storage(error.to_string()))?,
                "turn fact",
            )?;
            match event.event {
                RuntimeEvent::AssistantMessageCommitted { message_id, .. } => {
                    turn.process_message_ids.push(message_id);
                }
                RuntimeEvent::AttemptCompleted { .. } => {
                    turn.outcome = InheritedTurnOutcome::Completed;
                }
                RuntimeEvent::AttemptCancelled { .. } => {
                    turn.outcome = InheritedTurnOutcome::Cancelled;
                }
                RuntimeEvent::AttemptFailed { .. } => turn.outcome = InheritedTurnOutcome::Failed,
                RuntimeEvent::AttemptTimedOut { .. } => {
                    turn.outcome = InheritedTurnOutcome::TimedOut;
                }
                RuntimeEvent::AttemptLimitExceeded { .. } => {
                    turn.outcome = InheritedTurnOutcome::LimitExceeded;
                }
                _ => continue,
            }
            if !matches!(turn.outcome, InheritedTurnOutcome::IncompleteAtCut) {
                turn.ended_at = Some(event.timestamp);
                turn.preceding_message_id = connection.query_row("SELECT message_id FROM ledger_entries WHERE transcript_kind='message' AND position<(SELECT position FROM conversation_entries WHERE wire_sequence=?1) ORDER BY position DESC LIMIT 1", [event.sequence], |row| row.get::<_,String>(0)).optional().map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?.map(MessageId::new);
            }
        }
        if !turn.process_message_ids.is_empty()
            || !matches!(
                turn.outcome,
                InheritedTurnOutcome::IncompleteAtCut | InheritedTurnOutcome::Completed
            )
        {
            turns.push(turn);
        }
    }
    Ok(turns)
}

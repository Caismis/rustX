//! One transaction owns outline identity, location and bounded transcript selection.

#[cfg(test)]
mod tests;
use super::{
    Connection, OptionalExtension, StoreError, canonical::transcript::load_transcript_page,
    nonnegative, params, seq_to_i64, storage,
};
use crate::reading::{
    ConversationReadCut, ConversationTurn, ConversationTurnId, ConversationTurnPage,
    ConversationWindowAt, DurableConversationWindow, InheritedTurnOutcome, TURN_PAGE_MAX,
    TURN_PROMPT_PREVIEW_MAX, TURN_RESPONSE_PREVIEW_MAX, TurnExecution, TurnReadingProvenance,
};
use crate::sqlite::statements::FixedStatements;
use rustx_identity::{AttemptId, ConversationId, MessageId};

pub(super) mod attempt_facts;

pub const CUT_SQL: &str = "SELECT event_seq,trace_total,transcript,mutation,surface_revision,
    transcript_count,inbound_seq,pending_count,
    record->>'$.parent_position',record->'$.seed',
    (SELECT id FROM entries WHERE conversation_id=rustx_conversation_row() ORDER BY id DESC)
    FROM conversations WHERE rowid=rustx_conversation_row()";

pub(super) struct ConversationCoordinates {
    pub event_seq: u64,
    pub trace_total: u64,
    pub transcript: u64,
    pub mutation: u64,
    pub surface_revision: u64,
    pub transcript_count: u64,
    pub parent_position: Option<u64>,
    pub inbound_seq: u64,
    pub pending_count: u64,
    pub seed: Option<InheritedCoordinates>,
}

#[derive(serde::Deserialize)]
pub(super) struct InheritedCoordinates {
    pub transcript: u64,
}

fn decode_seed(raw: Option<&str>) -> Result<Option<InheritedCoordinates>, StoreError> {
    match raw {
        Some(seed) if seed != super::canonical::EMPTY_SEED => {
            super::decode(seed, "conversation seed").map(Some)
        }
        _ => Ok(None),
    }
}

pub fn cut(
    connection: &Connection,
    conversation: &ConversationId,
) -> Result<ConversationReadCut, StoreError> {
    read_cut(connection, conversation).map(|(cut, _)| cut)
}

pub(super) fn read_cut(
    connection: &Connection,
    conversation: &ConversationId,
) -> Result<(ConversationReadCut, u64), StoreError> {
    read_head(connection, conversation).map(|(cut, _)| cut)
}

pub(super) struct HeadFacts {
    pub lineage: bool,
    pub trace_total: u64,
}

pub(super) fn read_head(
    connection: &Connection,
    conversation: &ConversationId,
) -> Result<((ConversationReadCut, u64), HeadFacts), StoreError> {
    let (coords, seed_raw, through): (ConversationCoordinates, Option<String>, Option<i64>) =
        connection
            .query_row_cached(CUT_SQL, [], |row| {
                Ok((
                    ConversationCoordinates {
                        event_seq: row.get(0)?,
                        trace_total: row.get(1)?,
                        transcript: row.get(2)?,
                        mutation: row.get(3)?,
                        surface_revision: row.get(4)?,
                        transcript_count: row.get(5)?,
                        inbound_seq: row.get(6)?,
                        pending_count: row.get(7)?,
                        parent_position: row.get(8)?,
                        seed: None,
                    },
                    row.get(9)?,
                    row.get(10)?,
                ))
            })
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut coords = coords;
    coords.seed = decode_seed(seed_raw.as_deref())?;
    let facts = HeadFacts {
        lineage: coords.parent_position.is_some() || coords.seed.is_some(),
        trace_total: coords.trace_total,
    };
    let cut = coords.resolve(
        connection,
        conversation,
        nonnegative(through.unwrap_or(0), "read entry position")?,
    )?;
    Ok((cut, facts))
}

impl ConversationCoordinates {
    pub(super) fn resolve(
        self,
        connection: &Connection,
        conversation: &ConversationId,
        through: u64,
    ) -> Result<(ConversationReadCut, u64), StoreError> {
        let mut transcript = self.transcript;
        let mut transcript_total = self.transcript_count;
        let inherited_through = if self.parent_position.is_some() {
            let (last, count) = super::forks::transcript_bounds(connection, i64::MAX, i64::MAX)?;
            let last = nonnegative(last, "inherited transcript")?;
            transcript = transcript.max(last);
            transcript_total += nonnegative(count, "inherited transcript count")?;
            last
        } else {
            self.seed.map_or(0, |seed| seed.transcript)
        };
        Ok((
            ConversationReadCut {
                conversation_id: conversation.clone(),
                through: through
                    .max(transcript)
                    .max(self.parent_position.unwrap_or(0)),
                journal: self.event_seq,
                transcript,
                mutation_revision: self.mutation,
                ledger_through: self.surface_revision,
                surface_revision: crate::working_set::SurfaceRevision::new(self.surface_revision),
                transcript_total,
                pending_through: self.inbound_seq,
                pending_total: self.pending_count,
            },
            inherited_through,
        ))
    }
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
    0,0";

pub(super) fn at_entry(
    connection: &Connection,
    actual: &ConversationReadCut,
    requested: &crate::reading::EntryReadCut,
) -> Result<ConversationReadCut, StoreError> {
    let expired = StoreError::ObservationCutExpired;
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
    let (transcript, total) = if fork {
        let position = super::canonical::transcript::window::rows(
            connection,
            "t.position",
            1..=through,
            1,
            true,
            fork,
            |row| row.get::<_, u64>(0),
        )?
        .pop()
        .unwrap_or(0);
        (
            position,
            super::forks::transcript_rank(connection, position, ledger)?,
        )
    } else {
        (transcript, total)
    };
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
    read.surface_revision = crate::working_set::SurfaceRevision::new(ledger);
    read.transcript = transcript;
    read.transcript_total = total;
    Ok(read)
}

fn window_cut(
    connection: &Connection,
    conversation: &ConversationId,
    at: &ConversationWindowAt,
) -> Result<(ConversationReadCut, u64, HeadFacts), StoreError> {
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
) -> Result<bool, StoreError> {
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
) -> Result<(ConversationReadCut, u64, HeadFacts), StoreError> {
    let ((actual, inherited), head) = read_head(connection, conversation)?;
    if let Some(expected) = expected
        && (!expected.reconstructible_immutable_from(&actual)
            || !matches_entry(connection, &actual, expected)?)
    {
        return Err(StoreError::InvalidReference(
            "stale conversation read cut; reload the turn outline".into(),
        ));
    }
    Ok((expected.cloned().unwrap_or(actual), inherited, head))
}

const OWNERS: &str = concat!(
    "WITH owners AS (
    SELECT 0 AS source, p.provenance_ordinal AS ordering
    FROM documents p WHERE p.kind='turn_provenance' AND p.scope=rustx_conversation_row()
    UNION ALL
    SELECT 1,wire_sequence
    FROM entries INDEXED BY entries_kind
    WHERE conversation_id=rustx_conversation_row() AND wire_sequence<=?1 AND kind_code=",
    journal_key!(attempt_started),
    "
) "
);

fn location(
    connection: &Connection,
    id: &ConversationTurnId,
    cut: &ConversationReadCut,
) -> Result<Option<u64>, StoreError> {
    let mut earliest = None;
    for kind in [
        "assistant_message_committed",
        "attempt_completed",
        "attempt_cancelled",
        "attempt_failed",
        "attempt_timed_out",
        "attempt_limit_exceeded",
    ] {
        let kind_code = super::event_kind_key::code_for_name(kind).unwrap_or(-1);
        let conv_key: String = connection
            .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let fact: Option<(String, Option<String>)> = if let (Some(attempt_num), None) =
            super::event_envelope::parse_attempt_key(conv_key.as_str(), Some(&id.attempt_id))
        {
            connection.query_row(
                "SELECT coalesce(event_id, coalesce(wire_conversation_id,rustx_conversation()) || '-event-' || wire_sequence), event_json->>'$.message_id'
                 FROM entries INDEXED BY entries_attempt_seq
                 WHERE conversation_id=rustx_conversation_row() AND attempt_num=?1
                   AND wire_sequence<=?3 AND kind_code=?2
                 ORDER BY wire_sequence LIMIT 1",
                params![attempt_num,kind_code,cut.journal],
                |row|Ok((row.get(0)?,row.get(1)?))
            ).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?
        } else {
            connection.query_row(
                "SELECT coalesce(e.event_id, coalesce(e.wire_conversation_id,rustx_conversation()) || '-event-' || e.wire_sequence), e.event_json->>'$.message_id'
                 FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire
                   ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence
                 WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=16 AND r.ref_key=?1
                   AND r.wire_sequence<=?3 AND r.kind_code=?2
                 ORDER BY r.wire_sequence LIMIT 1",
                params![id.attempt_id.as_str(),kind_code,cut.journal],
                |row|Ok((row.get(0)?,row.get(1)?))
            ).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?
        };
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
            .map(rustx_transcript::durable::canonical::TranscriptCursor::get)
            .filter(|cursor| *cursor <= cut.transcript)
            .map(seq_to_i64)
            .transpose()?;
            if let Some(cursor) = cursor {
                earliest = Some(earliest.map_or(cursor, |previous: i64| previous.min(cursor)));
            }
        }
    }
    earliest
        .map(|position| nonnegative(position, "turn position"))
        .transpose()
}

fn message_preview(
    connection: &Connection,
    message_id: &MessageId,
    limit: usize,
) -> Result<String, StoreError> {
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

macro_rules! turn_prompt_sql {
    () => {
        "SELECT prompt_ordinal FROM turn_prompts
         WHERE conversation_id=rustx_conversation_row() AND attempt_key=rustx_attempt_key_text(?1)
           AND wire_sequence<=?2
         ORDER BY wire_sequence LIMIT 1"
    };
}

#[cfg(test)]
pub(super) const TURN_PROMPT_SQL: &str = turn_prompt_sql!();
pub(super) const LOCAL_PROMPT_SQL: &str = concat!(
    "SELECT message_id FROM ledger_entries WHERE message_ordinal=(",
    turn_prompt_sql!(),
    ")"
);

pub fn attempt_prompt(
    connection: &Connection,
    attempt: &AttemptId,
    through: u64,
) -> Result<Option<MessageId>, StoreError> {
    connection
        .query_row_cached(
            LOCAL_PROMPT_SQL,
            params![attempt.as_str(), seq_to_i64(through)?],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map(|id| id.map(MessageId::new))
        .map_err(|error| crate::sqlite::sqlite_error(&error, "turn prompt"))
}

fn final_response(
    connection: &Connection,
    members: impl Iterator<Item = MessageId>,
) -> Result<String, StoreError> {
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
    cut: &ConversationReadCut,
) -> Result<(String, String), StoreError> {
    let prompt = attempt_prompt(connection, attempt, cut.journal)?
        .map(|id| message_preview(connection, &id, TURN_PROMPT_PREVIEW_MAX))
        .transpose()?
        .unwrap_or_default();
    let settled: bool = connection
        .query_row(
            concat!(
                "SELECT EXISTS(SELECT 1 FROM entries INDEXED BY entries_attempt_seq
                 WHERE conversation_id=rustx_conversation_row() AND attempt_num=rustx_attempt_num(?1)
                   AND wire_sequence<=?2 AND kind_code BETWEEN ", journal_key!(attempt_completed), " AND ", journal_key!(attempt_limit_exceeded), ")
                 OR EXISTS(SELECT 1 FROM event_refs
                 WHERE conversation_id=rustx_conversation_row() AND scope_kind=16 AND ref_key=?1
                   AND wire_sequence<=?2 AND kind_code BETWEEN ", journal_key!(attempt_completed), " AND ", journal_key!(attempt_limit_exceeded), ")"
            ),
            params![attempt.as_str(), seq_to_i64(cut.journal)?],
            |row| row.get(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error,format!("turn settlement: {error}")))?;
    if !settled {
        return Ok((prompt, String::new()));
    }
    let conv_key: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let members = if let (Some(attempt_num), None) =
        super::event_envelope::parse_attempt_key(conv_key.as_str(), Some(attempt))
    {
        let mut statement = connection
            .prepare_cached(
                concat!("SELECT e.event_json->>'$.message_id' FROM entries e INDEXED BY entries_attempt_seq
                 WHERE e.conversation_id=rustx_conversation_row() AND e.attempt_num=?1 AND e.wire_sequence<=?2 AND e.kind_code=", journal_key!(assistant_message_committed), "
                 AND EXISTS(SELECT 1 FROM entries h INDEXED BY entries_message_id WHERE h.conversation_id=e.conversation_id AND h.message_id=e.event_json->>'$.message_id' AND json_extract(h.header_json,'$.has_text_preview')=1)
                 ORDER BY e.wire_sequence DESC LIMIT 1"),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error,format!("turn response: {error}")))?;
        statement
            .query_map(params![attempt_num, seq_to_i64(cut.journal)?], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|error| crate::sqlite::sqlite_error(&error, format!("turn response: {error}")))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| storage(format!("turn response: {error}")))?
    } else {
        let mut statement = connection
            .prepare_cached(
                concat!("SELECT e.event_json->>'$.message_id' FROM event_refs r
                 CROSS JOIN entries e INDEXED BY entries_wire
                   ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence
                 WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=16 AND r.ref_key=?1 AND r.wire_sequence<=?2 AND r.kind_code=", journal_key!(assistant_message_committed), "
                 AND EXISTS(SELECT 1 FROM entries h INDEXED BY entries_message_id WHERE h.conversation_id=e.conversation_id AND h.message_id=e.event_json->>'$.message_id' AND json_extract(h.header_json,'$.has_text_preview')=1)
                 ORDER BY r.wire_sequence DESC LIMIT 1"),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error,format!("turn response: {error}")))?;
        statement
            .query_map(params![attempt.as_str(), seq_to_i64(cut.journal)?], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|error| crate::sqlite::sqlite_error(&error, format!("turn response: {error}")))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| storage(format!("turn response: {error}")))?
    };
    Ok((
        prompt,
        final_response(connection, members.into_iter().map(MessageId::new))?,
    ))
}

pub(super) fn fork_turn_header(
    connection: &Connection,
    turn: &TurnReadingProvenance,
    ordinal: usize,
    cut: &ConversationReadCut,
) -> Result<ConversationTurn, StoreError> {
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
        cursor: cursor.map(rustx_transcript::durable::canonical::TranscriptCursor::new),
        prompt,
        response,
    })
}

pub fn turns(
    connection: &Connection,
    conversation: &ConversationId,
    offset: usize,
    limit: usize,
) -> Result<ConversationTurnPage, StoreError> {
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
            let mut header =
                super::observation_turn::native_inherited(connection, start, cut.ledger_through)?;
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
        let id = connection
                .query_row(
                    "SELECT coalesce(wire_conversation_id,rustx_conversation()),
                            CASE WHEN attempt_id IS NOT NULL THEN attempt_id WHEN attempt_num IS NOT NULL THEN coalesce(wire_conversation_id,rustx_conversation()) || '-attempt-' || attempt_num END
                     FROM conversation_entries WHERE wire_sequence=?1",
                    [start],
                    |row| {
                        Ok(ConversationTurnId {
                            conversation_id: ConversationId::new(row.get::<_, String>(0)?),
                            attempt_id: AttemptId::new(row.get::<_, String>(1)?),
                        })
                    },
                )
                .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let cursor = location(connection, &id, &cut)?;
        let (prompt, response) = local_previews(connection, &id.attempt_id, &cut)?;
        turns.push(ConversationTurn {
            id,
            ordinal: local_start + index + 1,
            cursor: cursor.map(rustx_transcript::durable::canonical::TranscriptCursor::new),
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
) -> Result<u64, StoreError> {
    let cursor: Option<i64> = connection.query_row(
        "SELECT position FROM ledger_entries WHERE message_id=?1 AND transcript_kind='message' AND position<=?2",
        params![id.as_str(),seq_to_i64(cut.transcript)?], |row| row.get(0),
    ).optional().map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let cursor = cursor.ok_or_else(|| {
        StoreError::InvalidReference("message is absent from this Conversation read cut".into())
    })?;
    nonnegative(cursor, "message location")
}

/// Select forward from one authoritative position without reading its prefix.
pub fn forward_window_before(
    connection: &Connection,
    cursor: u64,
    cut: &ConversationReadCut,
    limit: usize,
) -> Result<rustx_transcript::durable::canonical::TranscriptCursor, StoreError> {
    let last = forward_last(connection, cursor, cut, limit)?
        .ok_or_else(|| storage("missing target window"))?;
    Ok(rustx_transcript::durable::canonical::TranscriptCursor::new(
        last + 1,
    ))
}

fn forward_last(
    connection: &Connection,
    cursor: u64,
    cut: &ConversationReadCut,
    limit: usize,
) -> Result<Option<u64>, StoreError> {
    let mut positions = super::canonical::transcript::window::rows(
        connection,
        "t.position",
        seq_to_i64(cursor)?..=seq_to_i64(cut.transcript)?,
        limit,
        false,
        super::forks::is_fork(connection)?,
        |row| row.get(0),
    )?;
    Ok(positions.pop())
}

fn require_message_target(
    page: &crate::TranscriptPage,
    id: &MessageId,
    cursor: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
) -> Result<(), StoreError> {
    if page.entries.iter().any(|entry| Some(entry.cursor) == cursor
        && matches!(&entry.item, crate::TranscriptItem::Message { message } if message.id() == id)) {
        Ok(())
    } else {
        Err(StoreError::InvalidReference(
            "message is not readable at its native transcript position".into(),
        ))
    }
}
pub struct WindowSelection {
    pub(super) head: HeadFacts,
    pub inherited_through: u64,
    pub observed_target: Option<crate::observation::turn::ObservedTurnIdentity>,
    pub cut: ConversationReadCut,
    pub before: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
    pub target: Option<ConversationTurnId>,
    pub target_cursor: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
}
pub fn select_window(
    connection: &Connection,
    conversation: &ConversationId,
    at: &ConversationWindowAt,
    limit: usize,
) -> Result<WindowSelection, StoreError> {
    let (cut, inherited_through, head) = window_cut(connection, conversation, at)?;
    let mut target = None;
    let mut observed_target = None;
    let mut target_cursor = None;
    let before = match at {
        ConversationWindowAt::Latest => None,
        ConversationWindowAt::Older { before, .. } => Some(*before),
        ConversationWindowAt::Canonical { locator, .. } => {
            let ledger = crate::sqlite::content::canonical_position(connection, locator)?;
            if ledger > cut.ledger_through {
                return Err(StoreError::InvalidReference(
                    "canonical locator is outside native cut".into(),
                ));
            }
            let cursor:Option<u64>=connection.query_row("SELECT CASE WHEN transcript_kind='message' THEN position END FROM ledger_entries WHERE message_ordinal=?1 AND transcript_kind='message' AND position<=?2",params![ledger,cut.transcript],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?.flatten();
            let cursor = cursor.ok_or_else(|| {
                StoreError::InvalidReference(
                    "canonical locator has no visible native position".into(),
                )
            })?;
            target_cursor = Some(rustx_transcript::durable::canonical::TranscriptCursor::new(
                cursor,
            ));
            Some(forward_window_before(connection, cursor, &cut, limit)?)
        }
        ConversationWindowAt::Message { id, .. } => {
            let cursor = message_location(connection, id, &cut)?;
            target_cursor = Some(rustx_transcript::durable::canonical::TranscriptCursor::new(
                cursor,
            ));
            Some(forward_window_before(connection, cursor, &cut, limit)?)
        }
        ConversationWindowAt::Newer { after, .. } => {
            let last = forward_last(connection, after.get().saturating_add(1), &cut, limit)?;
            Some(rustx_transcript::durable::canonical::TranscriptCursor::new(
                last.unwrap_or(after.get()) + 1,
            ))
        }
        ConversationWindowAt::Turn { id, .. } => {
            let header = super::observation_turn::by_identity(connection, conversation, &cut, id)?;
            let cursor = header.cursor.ok_or_else(|| {
                StoreError::InvalidReference("turn has no published transcript location yet".into())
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
                StoreError::InvalidReference("turn has no published transcript location yet".into())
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
        head,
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
) -> Result<DurableConversationWindow, StoreError> {
    if limit == 0 || limit > TURN_PAGE_MAX {
        return Err(storage("conversation window limit must be 1 to 64"));
    }
    let WindowSelection {
        head: _,
        inherited_through: _,
        observed_target: _,
        cut,
        before,
        target,
        target_cursor,
    } = select_window(connection, conversation, at, limit)?;
    let upper = rustx_transcript::durable::canonical::TranscriptCursor::new(cut.transcript + 1);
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
    let newer_cursor = newer_cursor(&cut, page.entries.last().map(|entry| entry.cursor));
    Ok(DurableConversationWindow {
        cut,
        page,
        newer_cursor,
        target,
        target_cursor,
    })
}

pub(super) fn newer_cursor(
    cut: &ConversationReadCut,
    last: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
) -> Option<rustx_transcript::durable::canonical::TranscriptCursor> {
    last.filter(|cursor| cursor.get() < cut.transcript)
}

fn bound_tool_results(
    connection: &Connection,
    page: &mut crate::TranscriptPage,
    cut: &ConversationReadCut,
) -> Result<(), StoreError> {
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
) -> Result<TurnExecution, StoreError> {
    use rustx_events::types::RuntimeEvent as E;
    use rustx_transcript::model::finish::ModelFinishReason;
    let mut execution = TurnExecution::default();
    let mut activity = crate::response::timing::ActivityFold::default();
    let mut boundary = None;
    let mut closing = false;
    let conv_key: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut statement = connection
        .prepare_cached(&attempt_facts::EXECUTION)
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut rows = statement
        .query(params![attempt.as_str(), seq_to_i64(through)?])
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    while let Some(row) = rows
        .next()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
    {
        let event = super::event_envelope::decode_row(row, 0, &conv_key)?;
        match event.event {
            E::TurnStarted => execution.steps += 1,
            E::ModelRequestStarted { request_id, .. } => {
                execution.model_requests += 1;
                boundary = Some((event.sequence, request_id, None));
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
                    if let Some((_, current, reading)) = &mut boundary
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
    if let Some((start, request, Some(usage))) = boundary {
        let stored =
            super::request::snapshot::read_observed(connection, conversation, &request, start)?;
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
) -> Result<Vec<crate::reading::TurnReadingProvenance>, StoreError> {
    super::provenance::turns(connection)
}

pub fn lineage_turns(
    connection: &Connection,
    conversation: &ConversationId,
    through: u64,
) -> Result<Vec<crate::reading::TurnReadingProvenance>, StoreError> {
    use rustx_events::types::RuntimeEvent;
    let mut turns = inherited_turns(connection)?;
    let mut prefix = super::request::input::VerifiedPrefix::default();
    let conv_key: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut statement = connection.prepare("SELECT wire_sequence,wire_conversation_id,event_id,attempt_num,attempt_id,turn_num,turn_id,event_timestamp,event_json FROM entries INDEXED BY entries_kind WHERE conversation_id=rustx_conversation_row() AND kind_code=2 AND wire_sequence<=?1 ORDER BY wire_sequence").map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let mut rows = statement
        .query([seq_to_i64(through)?])
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut starts = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
    {
        starts.push(super::event_envelope::decode_row(row, 0, &conv_key)?);
    }
    for start in starts {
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
            prompt_message_id: attempt_prompt(connection, &id, through)?,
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
        let mut events = facts
            .query(params![id.as_str(), seq_to_i64(through)?])
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        while let Some(row) = events
            .next()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        {
            let event = super::event_envelope::decode_row(row, 0, &conv_key)?;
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

//! Project turns from indexed starts, adoptions, assistants and terminals at the requested cut.
use super::{Connection, OptionalExtension, StoreError, params, storage};
use crate::observation::turn::{ObservedTurn, ObservedTurnIdentity, ObservedTurnPage};
use crate::reading::{TURN_PROMPT_PREVIEW_MAX, TURN_RESPONSE_PREVIEW_MAX};
use crate::sqlite::statements::FixedStatements;
use rustx_identity::{AttemptId, ConversationId};
use serde::{Deserialize, Serialize};
const SAFE: u64 = rustx_observation::content::CONTENT_SAFE_INTEGER_MAX;
#[derive(Serialize, Deserialize)]
pub(super) struct Layout<I = ObservedTurnIdentity> {
    pub(super) id: I,
    ordinal: u64,
    pub(super) cursor: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
    prompt: Option<u64>,
    response: Option<u64>,
    settled: bool,
}

// Only deferred sources need a second query for the text prefix.
#[derive(Default)]
struct Previews {
    sources: Vec<(Option<i64>, u64, &'static str, usize)>,
}

impl Previews {
    fn select<I>(
        &mut self,
        layout: &Layout<I>,
        owner: Option<i64>,
        through: u64,
        slot: usize,
    ) -> Result<(), StoreError> {
        for (source, role) in [
            (layout.prompt, "user"),
            (layout.response.filter(|_| layout.settled), "assistant"),
        ] {
            if let Some(position) = source {
                if position == 0 || position > through {
                    return Err(storage("turn source outside ledger cut"));
                }
                self.sources.push((owner, position, role, slot));
            }
        }
        Ok(())
    }

    fn resolve(
        self,
        db: &Connection,
        mut put: impl FnMut(usize, bool, String),
    ) -> Result<(), StoreError> {
        let mut sources = self.sources;
        for (deferred, sql) in [(false, INLINE), (true, DEFERRED)] {
            if sources.is_empty() {
                break;
            }
            let mut statement = db
                .prepare_cached(sql)
                .map_err(|e| super::sqlite_error(&e, "prepare turn sources"))?;
            let mut rows = statement
                .query(params![
                    super::encode(&sources, "turn sources")?,
                    PREVIEW_BLOCKS + 1
                ])
                .map_err(|e| super::sqlite_error(&e, "select turn sources"))?;
            let mut pending = Vec::new();
            for (index, source) in sources.into_iter().enumerate() {
                let row = rows
                    .next()
                    .map_err(|e| super::sqlite_error(&e, "read turn source"))?
                    .ok_or_else(|| storage("turn source unavailable"))?;
                if row.get::<_, usize>(0).ok() != Some(index) {
                    return Err(storage("turn source differs from ledger owner"));
                }
                let Some(payload) = row
                    .get::<_, Option<String>>(1)
                    .map_err(|_| storage("turn source corrupt"))?
                else {
                    if deferred {
                        return Err(storage("turn body unavailable"));
                    }
                    pending.push(source);
                    continue;
                };
                let (_, _, role, slot) = source;
                let prompt = role == "user";
                let limit = if prompt {
                    TURN_PROMPT_PREVIEW_MAX
                } else {
                    TURN_RESPONSE_PREVIEW_MAX
                };
                let blocks: Vec<String> =
                    serde_json::from_str(&payload).map_err(|_| storage("turn content corrupt"))?;
                let preview = format_preview(blocks.iter().map(String::as_str), limit);
                if preview.is_empty() {
                    return Err(storage("empty turn source"));
                }
                put(slot, prompt, preview);
            }
            sources = pending;
        }
        Ok(())
    }

    fn fill(self, db: &Connection, turns: &mut [ObservedTurn]) -> Result<(), StoreError> {
        self.resolve(db, |slot, prompt, value| {
            if prompt {
                turns[slot].prompt = value;
            } else {
                turns[slot].response = value;
            }
        })?;
        turns.iter().try_for_each(validate_header)
    }
}

const PREVIEW_BLOCKS: usize = 32;

macro_rules! prefixes {
    ($json:literal,$path:literal) => {
        concat!("(SELECT json_group_array(prefix) FROM (
            SELECT rustx_turn_prefix(b.value->>'$.text') AS prefix FROM json_each(", $json, ",", $path, ") b
            WHERE b.value->>'$.type'='text' OR (s.value->>2='assistant' AND b.value->>'$.type'='refusal')
            LIMIT ?2))")
    };
}
const INLINE: &str = concat!("WITH source AS (
    SELECT conversation_id,message_id,message_ordinal,header_json,observation_identity_digest,
      CASE WHEN octet_length(record)<=16384 THEN record->'$.message' END AS inline_message
    FROM main.entries INDEXED BY entries_message_ordinal WHERE message_ordinal IS NOT NULL
    )
    SELECT s.key,
    CASE WHEN e.header_json->>'$.inline_bytes' IS NOT NULL THEN ",
    prefixes!("e.inline_message","'$.content'"),"
    WHEN e.header_json->>'$.deferred'=0 THEN ",
    prefixes!("e.header_json","'$.display.content'")," END
    FROM json_each(?1) s CROSS JOIN source e
    WHERE e.conversation_id=coalesce(s.value->>0,rustx_conversation_row()) AND e.message_ordinal=s.value->>1
      AND length(e.header_json)<=16384 AND length(e.observation_identity_digest)=32
      AND e.header_json->>'$.ledger_position'=e.message_ordinal
      AND e.header_json->>'$.role'=s.value->>2
      AND (s.value->>2!='user' OR e.header_json->>'$.opening_prompt'=1)
      AND ((e.header_json->>'$.inline_bytes' IS NOT NULL
           AND e.observation_identity_digest=rustx_message_identity(e.message_id)
           AND e.inline_message->>'$.id'=e.message_id AND e.inline_message->>'$.role'=s.value->>2)
           OR e.header_json->>'$.deferred'=1 OR (e.observation_identity_digest=rustx_message_identity(e.header_json->>'$.display.id')
           AND e.header_json->>'$.display.role'=s.value->>2))");

const DEFERRED: &str = concat!("SELECT s.key,",prefixes!("e.record->>'$.message'","'$.content'"),"
    FROM json_each(?1) s CROSS JOIN main.entries e INDEXED BY entries_message_ordinal
    WHERE e.conversation_id=coalesce(s.value->>0,rustx_conversation_row()) AND e.message_ordinal=s.value->>1
      AND e.observation_identity_digest=rustx_message_identity(e.message_id)
      AND e.record->>'$.message.id'=e.message_id AND e.record->>'$.message.role'=s.value->>2");

impl Layout {
    fn outline(self) -> ObservedTurn {
        ObservedTurn {
            id: self.id,
            ordinal: self.ordinal,
            cursor: self.cursor,
            prompt: String::new(),
            response: String::new(),
        }
    }
}

fn identity(
    conversation: &ConversationId,
    attempt: &AttemptId,
    source: crate::observation::turn::AttemptIdentitySource,
) -> ObservedTurnIdentity {
    ObservedTurnIdentity {
        conversation_id: conversation.clone(),
        attempt_id: (attempt.as_str().len() <= 512).then(|| attempt.clone()),
        attempt_id_source: (attempt.as_str().len() > 512).then_some(source),
    }
}
// Even whitespace-only output can produce an ellipsis when the reader
// exhausts its block or character budget.
pub(super) fn has_response(message: &super::MessageBlock) -> bool {
    let mut length = 0;
    for (index, value) in text_blocks(message).enumerate() {
        if index == PREVIEW_BLOCKS || length >= TURN_RESPONSE_PREVIEW_MAX * 2 {
            return true;
        }
        length += usize::from(length != 0);
        for (offset, ch) in value.chars().enumerate() {
            if offset == TURN_RESPONSE_PREVIEW_MAX * 2 || !ch.is_whitespace() {
                return true;
            }
            length += 1;
        }
    }
    false
}

fn native(
    db: &Connection,
    owner: Option<i64>,
    start: u64,
    journal: u64,
    ledger: u64,
) -> Result<Layout, StoreError> {
    let sql = "SELECT coalesce(s.wire_conversation_id, c.key), t.turn_ordinal, s.oversized_attempt_bytes,
         CASE WHEN s.oversized_attempt_bytes IS NULL THEN
             CASE WHEN t.attempt_id IS NOT NULL THEN t.attempt_id
                  WHEN t.attempt_num IS NOT NULL THEN coalesce(s.wire_conversation_id, c.key) || '-attempt-' || t.attempt_num END END,
         (SELECT p.prompt_ordinal FROM turn_prompts p
          WHERE p.conversation_id=s.conversation_id
            AND p.attempt_key=(CASE WHEN t.attempt_num IS NOT NULL THEN 'n:' || t.attempt_num WHEN t.attempt_id IS NOT NULL THEN 't:' || t.attempt_id ELSE '' END)
            AND p.wire_sequence BETWEEN s.wire_sequence AND ?3
          ORDER BY p.wire_sequence LIMIT 1),
         (SELECT ta.entry_id FROM turn_anchors ta
          WHERE ta.conversation_id=s.conversation_id AND ta.start_seq=s.wire_sequence
            AND ta.branch_turn_rank IS NOT NULL AND ta.wire_sequence<=?3
          ORDER BY ta.wire_sequence LIMIT 1),
         (SELECT ta.assistant_ledger FROM turn_anchors ta
          WHERE ta.conversation_id=s.conversation_id AND ta.start_seq=s.wire_sequence
            AND ta.wire_sequence<=?3 AND ta.assistant_ledger<=?4
          ORDER BY ta.wire_sequence DESC LIMIT 1),
         (SELECT ta.kind_code!=6 FROM turn_anchors ta
          WHERE ta.conversation_id=s.conversation_id AND ta.start_seq=s.wire_sequence
            AND ta.wire_sequence<=?3 ORDER BY ta.wire_sequence DESC LIMIT 1)
      FROM entries s INDEXED BY entries_wire
      CROSS JOIN conversations c ON c.id=s.conversation_id
      CROSS JOIN turns t ON t.conversation_id=s.conversation_id AND t.start_seq=s.wire_sequence
      WHERE s.conversation_id=coalesce(?1,rustx_conversation_row())
        AND s.wire_sequence=?2 AND s.wire_sequence<=?3 AND s.kind_code=2";
    db.query_row_cached(sql, params![owner, start, journal, ledger], |row| {
        let large: Option<u64> = row.get(2)?;
        let attempt: Option<String> = row.get(3)?;
        Ok(Layout {
            id: ObservedTurnIdentity {
                conversation_id: ConversationId::new(row.get::<_, String>(0)?),
                attempt_id: attempt.map(AttemptId::new),
                attempt_id_source: large
                    .map(|bytes| super::observation_identity::journal_bytes(start, bytes)),
            },
            ordinal: row.get(1)?,
            prompt: row.get(4)?,
            cursor: row
                .get::<_, Option<u64>>(5)?
                .map(rustx_transcript::durable::canonical::TranscriptCursor::new),
            response: row.get(6)?,
            settled: row.get::<_, Option<bool>>(7)?.unwrap_or(false),
        })
    })
    .map_err(|error| super::sqlite_error(&error, "read indexed turn"))
}

fn adoption_prompt<'a>(
    connection: &Connection,
    ids: impl IntoIterator<Item = &'a rustx_identity::MessageId>,
) -> Result<Option<u64>, StoreError> {
    #[derive(Deserialize)]
    struct Prompt {
        opening_prompt: bool,
        ledger_position: u64,
    }
    for id in ids {
        let source: Vec<u8> = connection.query_row_cached(
            "SELECT header_json FROM ledger_entries WHERE message_id=?1 AND header_json IS NOT NULL",
            [id.as_str()],
            |row| row.get(0),
        ).map_err(|error| crate::sqlite::sqlite_error(&error, "turn input header unavailable"))?;
        if source.len() > crate::observation::HEADER_ENCODED_MAX {
            return Err(storage("oversized turn input header"));
        }
        let header: Prompt = serde_json::from_slice(&source).map_err(|e| storage(e.to_string()))?;
        if header.opening_prompt {
            return Ok(Some(header.ledger_position));
        }
    }
    Ok(None)
}

pub fn preview(connection: &Connection, position: u64, limit: usize) -> Result<String, StoreError> {
    let message = super::observation::canonical_blocks::load(connection, position)?;
    Ok(message_preview(&message, limit))
}

fn text_blocks(message: &super::MessageBlock) -> Box<dyn Iterator<Item = &str> + '_> {
    use rustx_transcript::message::types::{
        AssistantContentBlock as Assistant, UserContentBlock as User,
    };
    use rustx_transcript::tools::types::ToolResultContent as Tool;
    match message {
        rustx_transcript::message::types::MessageBlock::Assistant(message) => {
            Box::new(message.content.iter().filter_map(|block| match block {
                Assistant::Text(value) => Some(value.text.as_str()),
                Assistant::Refusal(value) => Some(value.text.as_str()),
                _ => None,
            }))
        }
        rustx_transcript::message::types::MessageBlock::User(message) => {
            Box::new(message.content.iter().filter_map(|block| match block {
                User::Text(value) => Some(value.text.as_str()),
                _ => None,
            }))
        }
        rustx_transcript::message::types::MessageBlock::Tool(message) => Box::new(
            message
                .result
                .content
                .iter()
                .filter_map(|block| match block {
                    Tool::Text(value) => Some(value.text.as_str()),
                    _ => None,
                }),
        ),
    }
}
fn message_preview(message: &super::MessageBlock, limit: usize) -> String {
    format_preview(text_blocks(message), limit)
}
fn format_preview<'a>(blocks: impl Iterator<Item = &'a str>, limit: usize) -> String {
    #[cfg(test)]
    super::query_work::display(|work| work.previews += 1);
    let mut text = String::new();
    let mut unread = false;
    for (index, value) in blocks.enumerate() {
        if index == PREVIEW_BLOCKS || text.chars().count() >= limit * 2 {
            unread = true;
            break;
        }
        if !text.is_empty() {
            text.push(' ');
        }
        let mut chars = value.chars();
        text.extend(chars.by_ref().take(limit * 2));
        if chars.next().is_some() {
            unread = true;
            break;
        }
    }
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() > limit - 1 {
        format!(
            "{}…",
            normalized
                .chars()
                .take(limit - 1)
                .collect::<String>()
                .trim_end()
        )
    } else if unread {
        format!("{normalized}…")
    } else {
        normalized
    }
}
pub fn seed(connection: &Connection, seed: &crate::LineageSeed) -> Result<(), StoreError> {
    for (ordinal, turn) in seed.turns().iter().enumerate() {
        let Some(layout) =
            super::optional_display_value(seed_layout(connection, seed, ordinal, turn))?
        else {
            continue;
        };
        let index = i64::try_from(ordinal).map_err(|_| storage("turn ordinal exhausted"))?;
        // Native and observed readers have independent integrity witnesses.
        super::optional_display_layout(connection, || {
            super::provenance::write_turn_header(
                connection,
                index,
                super::provenance::TurnHeaderKind::Native,
                &layout,
            )
        })?;
        super::optional_display_layout(connection, || {
            let observed = Layout {
                id: identity(
                    &turn.id.conversation_id,
                    &turn.id.attempt_id,
                    super::observation_identity::inherited(
                        connection,
                        crate::observation::turn::InheritedAttemptIdentityKind::Turn,
                        layout.ordinal - 1,
                    )?,
                ),
                ordinal: layout.ordinal,
                cursor: layout.cursor,
                prompt: layout.prompt,
                response: layout.response,
                settled: layout.settled,
            };
            super::provenance::write_turn_header(
                connection,
                index,
                super::provenance::TurnHeaderKind::Observed,
                &observed,
            )
        })?;
    }
    Ok(())
}
fn seed_layout(
    connection: &Connection,
    seed: &crate::LineageSeed,
    ordinal: usize,
    turn: &crate::reading::TurnReadingProvenance,
) -> Result<Layout<crate::reading::ConversationTurnId>, StoreError> {
    let ordinal = u64::try_from(ordinal).map_err(|_| storage("turn ordinal exhausted"))?;
    let display_ordinal = ordinal
        .checked_add(1)
        .filter(|value| *value <= SAFE)
        .ok_or_else(|| storage("turn ordinal exceeds protocol range"))?;
    let members = super::observation_members::inherited_members(connection, ordinal)?;
    let cursor = if let Some(cursor) = members.first_cursor {
        Some(cursor)
    } else {
        connection.query_row("SELECT entry_id FROM inherited_turns INDEXED BY inherited_turns_by_provenance WHERE conversation_id=rustx_conversation_row() AND provenance_id=?1",[ordinal.to_string()],|row|row.get::<_,u64>(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?.map(rustx_transcript::durable::canonical::TranscriptCursor::new)
    };
    let inputs = turn.prompt_message_id.iter().chain(
        seed.completed_responses()
            .iter()
            .filter(|response| {
                response.origin.conversation_id == turn.id.conversation_id
                    && response.origin.attempt_id == turn.id.attempt_id
                    && response
                        .process_message_ids
                        .iter()
                        .any(|id| turn.process_message_ids.contains(id))
            })
            .filter_map(|response| response.retry_message_id.as_ref()),
    );
    let prompt = adoption_prompt(connection, inputs)?;
    let mut response = None;
    let settled = turn.outcome != crate::reading::InheritedTurnOutcome::IncompleteAtCut;
    if settled {
        for id in turn.process_message_ids.iter().rev() {
            let position = canonical_position(connection, id)?;
            let message = usize::try_from(position)
                .ok()
                .and_then(|n| n.checked_sub(1))
                .and_then(|index| seed.canonical().get(index))
                .filter(|message| message.id() == id)
                .ok_or_else(|| storage("inherited turn member position differs"))?;
            if has_response(message) {
                response = Some(position);
                break;
            }
        }
    }
    Ok(Layout {
        id: turn.id.clone(),
        ordinal: display_ordinal,
        cursor,
        prompt,
        response,
        settled,
    })
}

pub(super) fn native_inherited(
    connection: &Connection,
    ordinal: i64,
    through: u64,
) -> Result<crate::reading::ConversationTurn, StoreError> {
    let layout: Layout<crate::reading::ConversationTurnId> = super::provenance::read_turn_header(
        connection,
        ordinal,
        super::provenance::TurnHeaderKind::Native,
    )?;
    if i64::try_from(layout.ordinal).ok() != ordinal.checked_add(1) {
        return Err(storage("inherited turn header ordinal differs"));
    }
    super::provenance::validate_turn_cursor(connection, layout.cursor)?;
    let mut pending = Previews::default();
    pending.select(&layout, None, through, 0)?;
    let (mut prompt, mut response) = (String::new(), String::new());
    pending.resolve(connection, |_, input, text| {
        if input {
            prompt = text;
        } else {
            response = text;
        }
    })?;
    Ok(crate::reading::ConversationTurn {
        id: layout.id,
        ordinal: usize::try_from(layout.ordinal).map_err(|_| storage("turn ordinal exhausted"))?,
        cursor: layout.cursor,
        prompt,
        response,
    })
}

fn canonical_position(
    connection: &Connection,
    id: &rustx_identity::MessageId,
) -> Result<u64, StoreError> {
    connection
        .query_row_cached(
            "SELECT message_ordinal FROM conversation_entries WHERE message_id=?1",
            [id.as_str()],
            |row| row.get(0),
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, "native turn canonical position unavailable")
        })
}
pub(super) fn inherited(connection: &Connection, ordinal: u64) -> Result<Layout, StoreError> {
    let header: Layout = super::provenance::read_turn_header(
        connection,
        i64::try_from(ordinal).map_err(|_| storage("turn ordinal exhausted"))?,
        super::provenance::TurnHeaderKind::Observed,
    )?;
    if header.ordinal != ordinal + 1 {
        return Err(storage("inherited turn display ordinal differs"));
    }
    super::provenance::validate_turn_cursor(connection, header.cursor)?;
    Ok(header)
}
fn turn_total(connection: &Connection, through: u64) -> Result<u64, StoreError> {
    connection
        .query_row_cached(
                "SELECT COALESCE((SELECT turn_ordinal FROM turns WHERE conversation_id=rustx_conversation_row() AND start_seq<=?1 ORDER BY start_seq DESC LIMIT 1),
                (SELECT (record->>'$.seed.turns') FROM conversations WHERE rowid=rustx_conversation_row() AND json_type(record,'$.seed') IS NOT NULL),0)",
            [through],
            |row| row.get(0),
        )
        .map_err(|error| super::sqlite_error(&error, error.to_string()))
}
fn validate_header(header: &ObservedTurn) -> Result<(), StoreError> {
    if header.ordinal == 0
        || header.ordinal > SAFE
        || (header.id.attempt_id.is_none() && header.id.attempt_id_source.is_none())
        || rustx_observation::bounded::bounded_bytes(header, 8192).is_none()
    {
        return Err(storage("invalid finite turn display"));
    }
    Ok(())
}
fn fork_header(
    connection: &Connection,
    cut: &crate::reading::ConversationReadCut,
    turn: &crate::reading::TurnReadingProvenance,
    ordinal: usize,
) -> Result<ObservedTurn, StoreError> {
    let header = super::reading::fork_turn_header(connection, turn, ordinal, cut)?;
    let source = crate::observation::turn::AttemptIdentitySource::Inherited {
        kind: crate::observation::turn::InheritedAttemptIdentityKind::Turn,
        ordinal: ordinal as u64 - 1,
        domain: "attempt_id".into(),
        encoded_bytes: turn.id.attempt_id.as_str().len() as u64,
    };
    Ok(ObservedTurn {
        id: identity(&header.id.conversation_id, &header.id.attempt_id, source),
        ordinal: ordinal as u64,
        cursor: header.cursor,
        prompt: header.prompt,
        response: header.response,
    })
}

pub fn selected(
    connection: &Connection,
    conversation: &ConversationId,
    cut: &crate::reading::ConversationReadCut,
    ordinal: u64,
) -> Result<ObservedTurn, StoreError> {
    validate_cut(connection, conversation, cut)?;
    let fork = super::forks::history(connection)?;
    let fork_turns = fork
        .as_ref()
        .map_or(&[][..], |parent| parent.turns.as_slice());
    selected_with_fork(connection, cut, ordinal, fork_turns)
}

fn validate_cut(
    connection: &Connection,
    conversation: &ConversationId,
    cut: &crate::reading::ConversationReadCut,
) -> Result<(), StoreError> {
    let actual = super::reading::cut(connection, conversation)?;
    if !cut.reconstructible_immutable_from(&actual) {
        return Err(StoreError::ObservationCutExpired);
    }
    Ok(())
}

fn selected_with_fork(
    connection: &Connection,
    cut: &crate::reading::ConversationReadCut,
    ordinal: u64,
    fork_turns: &[crate::reading::TurnReadingProvenance],
) -> Result<ObservedTurn, StoreError> {
    if ordinal == 0 || ordinal > SAFE {
        return Err(StoreError::InvalidContentRange);
    }
    if let Some(turn) = fork_turns.get(usize::try_from(ordinal - 1).unwrap_or(usize::MAX)) {
        return fork_header(
            connection,
            cut,
            turn,
            usize::try_from(ordinal).unwrap_or(usize::MAX),
        );
    }
    let displayed = ordinal;
    let ordinal = ordinal - fork_turns.len() as u64;
    let total = turn_total(connection, cut.journal)?;
    if ordinal > total {
        return Err(StoreError::InvalidReference(
            "turn ordinal beyond captured outline".into(),
        ));
    }
    let mut pending = Previews::default();
    let mut turn = local_header(
        connection,
        cut,
        displayed,
        ordinal,
        inherited_base(connection)?,
        &mut pending,
        0,
    )?;
    pending.fill(connection, std::slice::from_mut(&mut turn))?;
    Ok(turn)
}

fn inherited_base(connection: &Connection) -> Result<u64, StoreError> {
    let (initialized,base):(bool,Option<u64>)=connection.query_row("SELECT (record->>'$.initialized'),(record->>'$.seed.turns') FROM conversations WHERE rowid=rustx_conversation_row()",[],|row|Ok((row.get(0)?,row.get(1)?))).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let base = base
        .or((!initialized).then_some(0))
        .ok_or_else(|| storage("native turn bootstrap evidence unavailable"))?;
    if u64::try_from(super::provenance::turn_header_count(connection)?)
        .map_err(|_| storage("negative inherited turn count"))?
        != base
    {
        return Err(storage(
            "inherited turn count differs from native bootstrap",
        ));
    }
    Ok(base)
}

fn local_header(
    connection: &Connection,
    cut: &crate::reading::ConversationReadCut,
    displayed: u64,
    ordinal: u64,
    base: u64,
    pending: &mut Previews,
    slot: usize,
) -> Result<ObservedTurn, StoreError> {
    let layout = if ordinal <= base {
        inherited(connection, ordinal - 1)?
    } else {
        let start:u64=connection.query_row_cached("SELECT start_seq FROM turns WHERE conversation_id=rustx_conversation_row() AND turn_ordinal=?1 AND start_seq<=?2",params![ordinal,cut.journal],|row|row.get(0)).map_err(|error|crate::sqlite::sqlite_error(&error,"native turn ordinal source unavailable"))?;
        native(connection, None, start, cut.journal, cut.ledger_through)?
    };
    pending.select(&layout, None, cut.ledger_through, slot)?;
    let mut header = layout.outline();
    header.ordinal = displayed;
    if header
        .cursor
        .is_some_and(|cursor| cursor.get() > cut.transcript)
    {
        header.cursor = None;
    }
    Ok(header)
}
// The page directory contains only native ordinals. Keep the journal cut for
// settlement, but read the display at the final retained assistant message.
struct BranchTurn {
    owner: i64,
    native: bool,
    anchor: u64,
    journal: u64,
    ledger: u64,
}

fn branch_turns(
    db: &Connection,
    local: u64,
    offset: Option<u64>,
    limit: usize,
) -> Result<(u64, Vec<BranchTurn>), StoreError> {
    if !super::forks::is_fork(db)? {
        return Ok((0, Vec::new()));
    }
    let mut query=db.prepare_cached(
        "WITH segments AS MATERIALIZED (SELECT * FROM fork_chain),
        imported(owner,native,anchor) AS MATERIALIZED (
        SELECT c.id,0,it.turn_ordinal FROM segments c
        CROSS JOIN main.inherited_turns it INDEXED BY inherited_turns_by_turn ON it.conversation_id=c.id
        CROSS JOIN main.entries e ON e.id=it.entry_id
        WHERE it.turn_ordinal IS NOT NULL AND e.message_ordinal<=c.ledger
        UNION SELECT c.id,0,it.provenance_id FROM segments c
        CROSS JOIN main.branch_terminals bt ON bt.conversation_id=c.id AND bt.transcript_kind='inherited_turn' AND bt.entry_id<=c.seed_through
        CROSS JOIN main.inherited_turns it ON it.conversation_id=c.id AND it.entry_id=bt.entry_id
        ), first_message AS MATERIALIZED (
          SELECT min(first_id) AS pos FROM (
            SELECT s.through,(SELECT m.id FROM main.entries m INDEXED BY entries_transcript_position_idx
              WHERE m.conversation_id=s.id AND m.transcript_kind='message'
              ORDER BY m.message_ordinal LIMIT 1) AS first_id FROM segments s
          ) WHERE first_id<=through
        ), cuts AS MATERIALIZED (
          SELECT c.id, coalesce((SELECT ta.branch_turn_rank FROM main.turn_anchors ta INDEXED BY turn_anchors_branch_cut
            WHERE ta.conversation_id=c.id AND ta.entry_id<coalesce(f.pos,9223372036854775807) AND ta.branch_turn_rank IS NOT NULL
            ORDER BY ta.entry_id DESC LIMIT 1),0) AS skipped, coalesce((SELECT ta.branch_turn_rank FROM main.turn_anchors ta INDEXED BY turn_anchors_branch_cut
            WHERE ta.conversation_id=c.id AND ta.entry_id<=c.transcript AND ta.branch_turn_rank IS NOT NULL
              AND ta.wire_sequence<=c.visible_journal ORDER BY ta.entry_id DESC LIMIT 1),0) AS last FROM segments c CROSS JOIN first_message f
        ), counts AS (
          SELECT id,skipped,max(0,last-skipped) AS n FROM cuts
        ), ranges AS MATERIALIZED (
          SELECT id,n,skipped,(SELECT count(*) FROM imported)+sum(n) OVER (ORDER BY id)-n AS base FROM counts
        ), totals AS (SELECT coalesce(max(base+n),0) AS inherited FROM ranges),
        bounds AS (SELECT min(?2,max(0,inherited+?3-1)/?1*?1) AS start FROM totals),
        page AS (
          SELECT * FROM (SELECT * FROM imported ORDER BY owner,anchor LIMIT ?1 OFFSET (SELECT start FROM bounds))
          UNION ALL
          SELECT r.id,1,ta.start_seq FROM bounds b CROSS JOIN ranges r
          CROSS JOIN main.turn_anchors ta INDEXED BY turn_anchors_branch_rank ON ta.conversation_id=r.id
          WHERE r.base<b.start+?1 AND r.base+r.n>b.start
            AND ta.branch_turn_rank BETWEEN r.skipped+max(1,b.start+1-r.base) AND r.skipped+min(r.n,b.start+?1-r.base))
        SELECT t.inherited,o.owner,o.native,o.anchor,c.journal,c.ledger FROM totals t
        LEFT JOIN page o ON true LEFT JOIN segments c ON o.owner=c.id
        ORDER BY o.owner,o.native,o.anchor").map_err(|e|super::sqlite_error(&e,"prepare branch turn ordinals"))?;
    let mut inherited = 0;
    let mut turns = Vec::with_capacity(limit);
    let mut rows = query
        .query(params![limit, offset.unwrap_or(SAFE), local])
        .map_err(|e| super::sqlite_error(&e, "select branch turns"))?;
    let read_error = |e| super::sqlite_error(&e, "read branch turn ordinals");
    while let Some(row) = rows.next().map_err(read_error)? {
        inherited = row.get(0).map_err(read_error)?;
        if let Some(owner) = row.get(1).map_err(read_error)? {
            turns.push(BranchTurn {
                owner,
                native: row.get(2).map_err(read_error)?,
                anchor: row.get(3).map_err(read_error)?,
                journal: row.get(4).map_err(read_error)?,
                ledger: row.get(5).map_err(read_error)?,
            });
        }
    }
    Ok((inherited, turns))
}

impl BranchTurn {
    fn header(
        &self,
        db: &Connection,
        cut: &crate::reading::ConversationReadCut,
        ordinal: usize,
        seed: &mut Option<super::SessionReader>,
        pending: &mut Previews,
        slot: usize,
    ) -> Result<ObservedTurn, StoreError> {
        if !self.native {
            // Only the root of a branch chain owns an independent seed.
            if seed.is_none() {
                let owner: String = db
                    .query_row(
                        "SELECT key FROM conversations WHERE id=?1 AND parent_id IS NULL",
                        [self.owner],
                        |row| row.get(0),
                    )
                    .map_err(|e| super::sqlite_error(&e, "branch seed owner"))?;
                let path =
                    std::path::Path::new(db.path().ok_or_else(|| storage("missing branch store"))?);
                *seed = Some(super::SessionReader::open_fork_parent(
                    ConversationId::new(owner),
                    path,
                )?);
            }
            let turn = seed
                .as_ref()
                .expect("opened seed owner")
                .read_transaction(|tx| {
                    let index =
                        i64::try_from(self.anchor).map_err(|_| storage("invalid seed ordinal"))?;
                    let mut turn = super::provenance::turn_at(tx, index)?;
                    let mut members = Vec::new();
                    for id in turn.process_message_ids {
                        if super::lineage::retained_message(tx, &id, self.ledger)? {
                            members.push(id);
                        }
                    }
                    turn.process_message_ids = members;
                    Ok(turn)
                })?;
            return fork_header(db, cut, &turn, ordinal);
        }
        let retained = native(db, Some(self.owner), self.anchor, self.journal, self.ledger)?;
        pending.select(
            &retained,
            Some(self.owner),
            self.ledger.min(cut.ledger_through),
            slot,
        )?;
        let mut turn = retained.outline();
        if let Some(source) = &turn.id.attempt_id_source {
            turn.id.attempt_id_source =
                Some(crate::observation::turn::AttemptIdentitySource::Inherited {
                    kind: crate::observation::turn::InheritedAttemptIdentityKind::Turn,
                    ordinal: ordinal as u64 - 1,
                    domain: "attempt_id".into(),
                    encoded_bytes: match source {
                        crate::observation::turn::AttemptIdentitySource::Journal {
                            field, ..
                        } => field.encoded_bytes,
                        crate::observation::turn::AttemptIdentitySource::Inherited { .. } => {
                            return Err(storage("unexpected native branch identity"));
                        }
                    },
                });
        }
        turn.ordinal = ordinal as u64;

        if turn.cursor.is_some_and(|c| c.get() > cut.transcript) {
            turn.cursor = None;
        }
        Ok(turn)
    }
}

pub fn page(
    connection: &Connection,
    conversation: &ConversationId,
    upper: Option<&crate::reading::ConversationReadCut>,
    offset: Option<u64>,
    limit: usize,
) -> Result<ObservedTurnPage, StoreError> {
    if offset.is_some_and(|value| value > SAFE) {
        return Err(StoreError::InvalidContentRange);
    }
    if limit == 0 || limit > 64 {
        return Err(StoreError::InvalidContentRange);
    }
    let (cut, _, _) = super::reading::committed_prefix(connection, conversation, upper)?;
    let local = turn_total(connection, cut.journal)?;
    let (inherited, fork_turns) = branch_turns(connection, local, offset, limit)?;
    let total = local + inherited;
    let last = total.saturating_sub(1) / limit as u64 * limit as u64;
    let offset = offset.unwrap_or(last).min(last);
    if offset > SAFE {
        return Err(StoreError::InvalidContentRange);
    }
    let end = offset
        .checked_add(limit as u64)
        .ok_or(StoreError::InvalidContentRange)?
        .min(total);
    if end > SAFE {
        return Err(StoreError::InvalidContentRange);
    }
    let mut turns = Vec::with_capacity(limit);
    let mut seed = None;
    let mut pending = Previews::default();
    for (turn, rank) in fork_turns.iter().zip(offset..end.min(inherited)) {
        let index = usize::try_from(rank).map_err(|_| StoreError::InvalidContentRange)?;
        turns.push(turn.header(
            connection,
            &cut,
            index + 1,
            &mut seed,
            &mut pending,
            turns.len(),
        )?);
    }
    if end > inherited {
        let base = inherited_base(connection)?;
        for rank in offset.max(inherited)..end {
            turns.push(local_header(
                connection,
                &cut,
                rank + 1,
                rank + 1 - inherited,
                base,
                &mut pending,
                turns.len(),
            )?);
        }
    }
    pending.fill(connection, &mut turns)?;
    let page = ObservedTurnPage {
        cut,
        total,
        offset,
        turns,
    };
    if rustx_observation::bounded::bounded_bytes(&page, 786_432).is_none() {
        return Err(storage("turn page exceeds bounded reply"));
    }
    Ok(page)
}
pub fn by_identity(
    connection: &Connection,
    conversation: &ConversationId,
    cut: &crate::reading::ConversationReadCut,
    id: &crate::reading::ConversationTurnId,
) -> Result<ObservedTurn, StoreError> {
    validate_cut(connection, conversation, cut)?;
    let fork = super::forks::history(connection)?;
    let fork_turns = fork
        .as_ref()
        .map_or(&[][..], |parent| parent.turns.as_slice());
    if let Some((index, turn)) = fork_turns
        .iter()
        .enumerate()
        .find(|(_, turn)| turn.id == *id)
    {
        return fork_header(connection, cut, turn, index + 1);
    }
    let conv_key: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let local: Option<u64> = if let (Some(attempt_num), None) =
        super::event_envelope::parse_attempt_key(conv_key.as_str(), Some(&id.attempt_id))
    {
        connection.query_row(concat!("SELECT t.turn_ordinal FROM entries e INDEXED BY entries_attempt_seq CROSS JOIN turns t ON t.conversation_id=e.conversation_id AND t.start_seq=e.wire_sequence WHERE e.conversation_id=rustx_conversation_row() AND e.attempt_num=?1 AND coalesce(e.wire_conversation_id,rustx_conversation())=?2 AND e.kind_code=", journal_key!(attempt_started), " AND e.wire_sequence<=?3 ORDER BY e.wire_sequence LIMIT 1"),params![attempt_num,id.conversation_id.as_str(),cut.journal],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?
    } else {
        connection.query_row(concat!("SELECT t.turn_ordinal FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence CROSS JOIN turns t ON t.conversation_id=e.conversation_id AND t.start_seq=e.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=16 AND r.ref_key=?1 AND r.kind_code=", journal_key!(attempt_started), " AND r.wire_sequence<=?3 AND coalesce(e.wire_conversation_id,rustx_conversation())=?2 ORDER BY r.wire_sequence LIMIT 1"),params![id.attempt_id.as_str(),id.conversation_id.as_str(),cut.journal],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?
    };
    let ordinal = if let Some(ordinal) = local {
        ordinal
    } else {
        let inherited:u64=connection.query_row("SELECT provenance_ordinal FROM documents WHERE kind='turn_provenance' AND scope=rustx_conversation_row() AND json_extract(provenance_payload,'$.id.conversation_id')=?1 AND json_extract(provenance_payload,'$.id.attempt_id')=?2",params![id.conversation_id.as_str(),id.attempt_id.as_str()],|row|row.get(0)).map_err(|_|StoreError::InvalidReference("turn absent from this conversation".into()))?;
        inherited
            .checked_add(1)
            .ok_or(StoreError::InvalidContentRange)?
    };
    selected_with_fork(
        connection,
        cut,
        ordinal + fork_turns.len() as u64,
        fork_turns,
    )
}

#[cfg(test)]
pub(super) fn take_previews() -> usize {
    super::query_work::display(|work| std::mem::take(&mut work.previews))
}

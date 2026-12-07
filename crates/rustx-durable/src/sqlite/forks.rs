//! Tree forks share immutable Ledger entries with their ancestors. The local
//! conversation view still owns the Journal and all new writes.

use super::{Connection, ConversationStoreError, SqliteConversationStore, sqlite_error, storage};
use crate::reading::{ConversationTurnId, LineageReadCut, TurnReadingProvenance};
use crate::sqlite::statements::FixedStatements;
use rusqlite::OptionalExtension;
use rustx_types::runtime::identity::{AttemptId, ConversationId, MessageId};
use std::path::Path;

const FORK_VIEWS: &str = "
CREATE TEMP VIEW fork_chain AS
    WITH RECURSIVE chain(id, through, journal) AS (
        SELECT parent_id, parent_through, record->>'$.parent_journal' FROM main.conversations
        WHERE id=rustx_conversation_row() AND parent_id IS NOT NULL
        UNION ALL
        SELECT c.parent_id, min(chain.through, c.parent_through), c.record->>'$.parent_journal'
        FROM chain JOIN main.conversations c ON c.id=chain.id
        WHERE c.parent_id IS NOT NULL
    ) SELECT * FROM chain;
CREATE TEMP VIEW fork_entries AS
    SELECT e.* FROM fork_chain c JOIN main.entries e
        ON e.conversation_id=c.id AND e.id<=c.through
    WHERE e.message_ordinal IS NOT NULL;
CREATE TEMP VIEW ledger_entries AS
    SELECT * FROM main.ledger_entries
    UNION ALL
    SELECT e.id, rustx_conversation(), e.* FROM fork_entries e;
CREATE TEMP VIEW ledger_message_headers AS
    SELECT message_ordinal,header_json FROM ledger_entries;
CREATE TEMP VIEW canonical_messages AS
    SELECT * FROM main.canonical_messages
    UNION ALL
    SELECT m.id, rustx_conversation(), m.*,
        CASE WHEN m.tool_result_position IS NULL THEN m.message_json ELSE (
            SELECT json_set(m.message_json,'$.result',e.event_json->'$.event.result')
            FROM main.entries e
            WHERE e.conversation_id=m.conversation_id AND e.id=m.tool_result_position
              AND e.event_kind='tool_execution_completed'
              AND json_type(e.event_json,'$.event.result')='object'
              AND rustx_content_digest(e.event_json->'$.event.result')=m.record->>'$.tool_result.digest'
        ) END
    FROM fork_entries m;
CREATE TEMP VIEW fork_terminals AS
    SELECT e.id,e.wire_conversation_id AS conversation,e.attempt_id AS attempt
    FROM fork_chain c JOIN main.entries e ON e.conversation_id=c.id
    WHERE e.transcript_kind='attempt_terminal' AND e.wire_sequence<=c.journal
      AND (SELECT m.id FROM main.entries m
           WHERE m.conversation_id=c.id AND m.transcript_kind='message' AND m.id<e.id
           ORDER BY m.id DESC LIMIT 1)<=c.through
      AND NOT EXISTS (SELECT 1 FROM main.entries a
          JOIN fork_entries m ON m.message_id=a.event_message_id
          WHERE a.conversation_id=c.id AND a.attempt_key=e.attempt_key
            AND a.event_kind='assistant_message_committed' AND a.wire_sequence<=c.journal)
    UNION ALL
    SELECT e.id,p.provenance_payload->>'$.id.conversation_id',p.provenance_payload->>'$.id.attempt_id'
    FROM fork_chain c JOIN main.entries e ON e.conversation_id=c.id
    JOIN document_revisions p ON p.scope=c.id AND p.kind='turn_provenance'
      AND CAST(p.provenance_ordinal AS TEXT)=CAST(e.record->>'$.provenance_id' AS TEXT)
    JOIN fork_entries m ON m.message_id=p.provenance_payload->>'$.preceding_message_id'
    WHERE e.transcript_kind='inherited_turn';
CREATE TEMP VIEW fork_transcript AS
    SELECT id AS position,message_ordinal AS ledger_position,header_json,0 AS journal_position,
           transcript_kind AS native_reference_kind,message_id AS native_reference_id
    FROM fork_entries WHERE transcript_kind='message'
    UNION ALL
    SELECT id,NULL,NULL,0,'fork_terminal',CAST(id AS TEXT) FROM fork_terminals;
CREATE TEMP VIEW visible_transcript AS
    SELECT position,ledger_position,header_json,journal_position,native_reference_kind,native_reference_id,
           transcript_rank + (SELECT count(*) FROM fork_transcript) AS transcript_rank
    FROM main.visible_transcript
    UNION ALL
    SELECT *,row_number() OVER (ORDER BY position) FROM fork_transcript;";

pub(super) fn history(
    connection: &Connection,
) -> Result<Option<LineageReadCut>, ConversationStoreError> {
    let parent: Option<(String, u64, u64, u64, u64)> = connection.query_row_cached(
        "SELECT p.key,c.record->>'$.parent_ledger',c.record->>'$.parent_observed_through',
                c.record->>'$.parent_journal',c.record->>'$.parent_projection'
         FROM conversations c JOIN conversations p ON p.id=c.parent_id WHERE c.id=rustx_conversation_row()",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    ).optional().map_err(|error| sqlite_error(&error, "read tree fork parent"))?;
    let Some((parent, ledger, through, journal, projection)) = parent else {
        return Ok(None);
    };
    let database = connection
        .path()
        .ok_or_else(|| storage("tree fork requires a Session store"))?;
    let parent = ConversationId::new(parent);
    let store = SqliteConversationStore::open_fork_parent(parent.clone(), Path::new(database))?;
    let mut cut = store.read_transaction(|tx| {
        super::lineage::read_frozen(tx, &parent, ledger, through, journal)
    })?;
    cut.turns
        .retain(|turn| !turn.process_message_ids.is_empty() || turn.preceding_message_id.is_some());
    cut.adopted_batches
        .retain(|batch| *batch.end() as u64 <= ledger);
    cut.projections
        .retain(|checkpoint| checkpoint.activation.activation.0 <= projection);
    Ok(Some(cut))
}

pub(super) fn terminal(
    connection: &Connection,
    position: u64,
) -> Result<TurnReadingProvenance, ConversationStoreError> {
    let (conversation, attempt): (String, String) = connection
        .query_row_cached(
            "SELECT conversation,attempt FROM temp.fork_terminals WHERE id=?1",
            [position],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|error| sqlite_error(&error, "read inherited terminal identity"))?;
    let id = ConversationTurnId {
        conversation_id: ConversationId::new(conversation),
        attempt_id: AttemptId::new(attempt),
    };
    history(connection)?
        .and_then(|cut| cut.turns.into_iter().find(|turn| turn.id == id))
        .ok_or_else(|| storage("inherited terminal has no frozen turn"))
}

pub(super) fn process(
    connection: &Connection,
    cut: &crate::observation::ObservationReadCut,
    cursor: u64,
) -> Result<Option<crate::observation::turn::TurnProcessView>, ConversationStoreError> {
    let item: Option<String> = connection
        .query_row_cached(
            "SELECT native_reference_kind FROM temp.fork_transcript WHERE position=?1",
            [cursor],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, "read tree fork transcript item"))?;
    let Some(kind) = item else {
        return Ok(None);
    };
    let (counts, fallback) = if kind == "fork_terminal" {
        let turn = terminal(connection, cursor)?;
        (
            members(connection, |candidate| turn.id == candidate.id)?,
            Some(crate::TranscriptCursor::new(cursor)),
        )
    } else {
        let id: String = connection.query_row_cached(
            "SELECT coalesce(message_json->>'$.occurrence.assistant_message_id',message_id) FROM temp.fork_entries WHERE id=?1",
            [cursor], |row| row.get(0),
        ).map_err(|error| sqlite_error(&error, "read inherited process owner"))?;
        (message_members(connection, &MessageId::new(id))?, None)
    };
    counts
        .map(|counts| super::observation_members::process_view(connection, cut, counts, fallback))
        .transpose()
        .map(Option::flatten)
}

pub(super) fn message_members(
    connection: &Connection,
    id: &MessageId,
) -> Result<Option<crate::observation::AttemptMemberCounts>, ConversationStoreError> {
    members(connection, |turn| turn.process_message_ids.contains(id))
}

fn members(
    connection: &Connection,
    selected: impl Fn(&TurnReadingProvenance) -> bool,
) -> Result<Option<crate::observation::AttemptMemberCounts>, ConversationStoreError> {
    let Some(parent) = history(connection)? else {
        return Ok(None);
    };
    let Some((ordinal, turn)) = parent
        .turns
        .iter()
        .enumerate()
        .find(|(_, turn)| selected(turn))
    else {
        return Ok(None);
    };
    let closing = parent
        .completed_responses
        .iter()
        .find(|response| {
            response.origin.conversation_id == turn.id.conversation_id
                && response.origin.attempt_id == turn.id.attempt_id
        })
        .map(|response| response.closing_message_id.as_str());
    let source = (turn.id.attempt_id.as_str().len() > 512)
        .then(|| {
            Ok::<_, ConversationStoreError>(
                crate::observation::turn::AttemptIdentitySource::Inherited {
                    kind: crate::observation::turn::InheritedAttemptIdentityKind::Turn,
                    ordinal: ordinal as u64,
                    domain: format!("transcript.turns.{ordinal}.identity"),
                    encoded_bytes: super::observation_request_summary::serialized_bytes(
                        &turn.id.attempt_id,
                    )?,
                },
            )
        })
        .transpose()?;
    super::observation_members::inherited_turn_members(connection, turn, closing, source).map(Some)
}

pub(super) fn response_at(
    connection: &Connection,
    cursor: u64,
) -> Result<Option<crate::observation::ResponseIdentitySource>, ConversationStoreError> {
    let message: Option<String> = connection
        .query_row_cached(
            "SELECT message_id FROM temp.fork_entries WHERE id=?1 AND transcript_kind='message'",
            [cursor],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, "read inherited response position"))?;
    let Some(message) = message else {
        return Ok(None);
    };
    Ok(history(connection)?.and_then(|cut| {
        cut.completed_responses
            .iter()
            .position(|response| response.closing_message_id.as_str() == message)
            .map(
                |ordinal| crate::observation::ResponseIdentitySource::Inherited {
                    ordinal: ordinal as u64,
                },
            )
    }))
}

pub(super) fn response(
    connection: &Connection,
    ordinal: u64,
) -> Result<Option<crate::response::CompletedResponseProvenance>, ConversationStoreError> {
    let index =
        usize::try_from(ordinal).map_err(|_| ConversationStoreError::InvalidContentRange)?;
    Ok(history(connection)?.and_then(|cut| cut.completed_responses.into_iter().nth(index)))
}

pub(super) fn response_header(
    connection: &Connection,
    ordinal: u64,
    ledger: u64,
) -> Result<Option<crate::observation::InheritedResponseHeader>, ConversationStoreError> {
    let native_ordinal = super::seq_to_i64(ordinal)?;
    response(connection, ordinal)?
        .map(|response| super::provenance::response_header(connection, native_ordinal, &response))
        .transpose()
        .map(|header| header.filter(|header| header.response.closing_ledger_position <= ledger))
}

pub(super) fn is_fork(connection: &Connection) -> Result<bool, ConversationStoreError> {
    connection
        .query_row_cached(
            "SELECT parent_id IS NOT NULL FROM conversations WHERE id=rustx_conversation_row()",
            [],
            |row| row.get(0),
        )
        .map_err(|error| sqlite_error(&error, "read tree fork identity"))
}

pub(super) fn select_views(
    connection: &Connection,
    forked: bool,
) -> Result<(), ConversationStoreError> {
    let sql = if forked {
        FORK_VIEWS
    } else {
        "DROP VIEW IF EXISTS temp.visible_transcript;
         DROP VIEW IF EXISTS temp.canonical_messages;
         DROP VIEW IF EXISTS temp.ledger_message_headers;
DROP VIEW IF EXISTS temp.ledger_entries;
         DROP VIEW IF EXISTS temp.fork_transcript;
         DROP VIEW IF EXISTS temp.fork_terminals;
         DROP VIEW IF EXISTS temp.fork_entries;
         DROP VIEW IF EXISTS temp.fork_chain;"
    };
    connection
        .execute_batch(sql)
        .map_err(|error| sqlite_error(&error, "select Conversation Ledger views"))
}

use super::schema::Database;
use super::{Connection, ConversationStoreError, SqliteConversationStore, sqlite_error, storage};
use crate::reading::{ConversationTurnId, LineageReadCut, TurnReadingProvenance};
use crate::sqlite::statements::FixedStatements;
use rusqlite::OptionalExtension;
use rustx_types::runtime::identity::{AttemptId, ConversationId, MessageId};
use std::collections::{BTreeSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

mod page;
pub(super) use page::Page;

const FORK_VIEWS: &str = "
CREATE TEMP VIEW fork_chain AS
    WITH RECURSIVE chain(id, through, journal, ledger, observed) AS (
        SELECT parent_id, parent_through, record->>'$.parent_journal',
            record->>'$.parent_ledger',record->>'$.parent_observed_through' FROM main.conversations
        WHERE id=rustx_conversation_row() AND parent_id < id
        UNION ALL
        SELECT c.parent_id, min(chain.through, c.parent_through), c.record->>'$.parent_journal',
            min(chain.ledger,c.record->>'$.parent_ledger'),
            min(chain.observed,c.record->>'$.parent_observed_through')
        FROM chain JOIN main.conversations c ON c.id=chain.id
        WHERE c.parent_id < c.id
    ), segments AS (
      SELECT id,through,journal,ledger,
        CASE WHEN ledger=0 THEN 0 ELSE min(observed,coalesce((
            SELECT m.id-1 FROM main.entries m INDEXED BY entries_transcript_position_idx
            WHERE m.conversation_id=c.id AND m.transcript_kind='message'
                AND m.message_ordinal>c.ledger
            ORDER BY m.message_ordinal LIMIT 1),observed)) END AS transcript
      FROM chain c
    )
    SELECT s.*, CASE WHEN s.ledger=0 THEN 0 ELSE coalesce((
        SELECT n.header_journal FROM main.entries n
        CROSS JOIN main.entries w ON w.conversation_id=n.conversation_id
          AND w.wire_sequence=n.header_journal+1 AND w.id>n.id
        WHERE n.id=s.transcript+1 AND n.conversation_id=s.id AND n.transcript_kind='message'
          AND n.header_journal<s.journal),s.journal) END AS visible_journal
    FROM segments s;
CREATE TEMP VIEW fork_entries AS
    SELECT e.* FROM fork_chain c CROSS JOIN main.entries e
        ON e.conversation_id=c.id AND e.id<=c.through
    WHERE e.message_ordinal IS NOT NULL;
CREATE TEMP VIEW ledger_entries AS
    SELECT * FROM main.ledger_entries
    UNION ALL
    SELECT e.id, rustx_conversation(), e.* FROM fork_entries e;
CREATE TEMP VIEW ledger_message_headers AS
    SELECT message_ordinal,header_json FROM ledger_entries;
CREATE TEMP VIEW fork_messages AS
    SELECT m.*,
        CASE WHEN m.context=2 AND json_type(m.record,'$.message.kind.context.agent_status') IS NOT NULL
             THEN rustx_inherited_context(m.message_json)
             WHEN m.tool_result_position IS NULL THEN m.message_json ELSE (
            SELECT json_set(m.message_json,'$.result',e.event_json->'$.event.result')
            FROM main.entries e
            WHERE e.conversation_id=m.conversation_id AND e.id=m.tool_result_position
              AND e.event_kind='tool_execution_completed'
              AND json_type(e.event_json,'$.event.result')='object'
              AND rustx_content_digest(e.event_json->'$.event.result')=m.record->>'$.tool_result.digest'
        ) END AS resolved_message_json
    FROM fork_entries m;
CREATE TEMP VIEW canonical_messages AS
    SELECT * FROM main.canonical_messages
    UNION ALL
    SELECT m.id, rustx_conversation(), m.* FROM fork_messages m;
-- Keep id ranges out of index selection: totals seek by kind and wire,
-- while a single visible terminal can still seek directly by rowid.
CREATE TEMP VIEW fork_attempt_terminals AS
    SELECT e.id,e.wire_conversation_id AS conversation,e.attempt_id AS attempt
    FROM fork_chain c CROSS JOIN main.entries e
      ON e.conversation_id=c.id AND e.event_kind_key IN
          ('attempt_cancelled','attempt_failed','attempt_timed_out','attempt_limit_exceeded')
    WHERE e.transcript_kind='attempt_terminal' AND e.wire_sequence<=c.visible_journal AND +e.id<=c.transcript
      AND +e.id>(SELECT m.id FROM main.entries m INDEXED BY entries_transcript_position_idx
           WHERE m.conversation_id=c.id AND m.transcript_kind='message' AND m.message_ordinal<=c.ledger AND m.id<=c.through
           ORDER BY m.message_ordinal LIMIT 1)
      AND NOT EXISTS (SELECT 1 FROM main.entries a INDEXED BY entries_journal_attempt_kind_idx
          CROSS JOIN fork_entries m ON m.message_id=a.event_message_id
          WHERE a.conversation_id=c.id AND a.attempt_key=e.attempt_key
            AND a.event_kind_key=x'0006' AND a.wire_sequence<=c.journal);
CREATE TEMP VIEW fork_seed_terminals AS
    SELECT e.id,p.provenance_payload->>'$.id.conversation_id',p.provenance_payload->>'$.id.attempt_id'
    FROM fork_chain c CROSS JOIN main.entries e INDEXED BY entries_inherited_transcript ON e.conversation_id=c.id
    CROSS JOIN document_revisions p ON p.scope=c.id AND p.kind='turn_provenance'
      AND p.provenance_ordinal=e.record->>'$.provenance_id'
    CROSS JOIN fork_chain a CROSS JOIN main.entries m ON m.conversation_id=a.id
      AND m.id<=a.through AND m.message_id=p.provenance_payload->>'$.preceding_message_id'
    WHERE e.transcript_kind='inherited_turn' AND m.message_ordinal IS NOT NULL;
CREATE TEMP VIEW fork_terminals AS
    SELECT * FROM fork_attempt_terminals
    UNION ALL SELECT * FROM fork_seed_terminals;
CREATE TEMP VIEW inherited_transcript_candidates AS
    SELECT e.conversation_id,e.id AS position,e.message_ordinal AS ledger_position,
           e.header_json,0 AS journal_position,
           CASE WHEN e.transcript_kind='message' THEN 'message' ELSE 'fork_terminal' END AS native_reference_kind,
           CASE WHEN e.transcript_kind='message' THEN e.message_id ELSE CAST(e.id AS TEXT) END AS native_reference_id
    FROM main.entries e INDEXED BY entries_visible_transcript
    WHERE e.transcript_kind IS NOT NULL AND (
        (e.transcript_kind='message' AND e.message_ordinal IS NOT NULL)
        OR (e.transcript_kind='attempt_terminal'
            AND EXISTS (SELECT 1 FROM fork_attempt_terminals f WHERE f.id=e.id))
        OR (e.transcript_kind='inherited_turn'
            AND EXISTS (SELECT 1 FROM fork_seed_terminals f WHERE f.id=e.id)));
CREATE TEMP VIEW fork_transcript AS
    SELECT e.id AS position FROM fork_chain c
    CROSS JOIN main.entries e INDEXED BY entries_transcript_position_idx
      ON e.conversation_id=c.id AND e.id<=c.through
    WHERE e.transcript_kind='message' AND e.message_ordinal IS NOT NULL
    UNION ALL
    SELECT id FROM fork_terminals;
CREATE TEMP VIEW visible_transcript AS
    SELECT e.id AS position,
           CASE WHEN local.position IS NOT NULL OR e.transcript_kind='message'
                THEN e.message_ordinal END AS ledger_position,
           CASE WHEN local.position IS NOT NULL OR e.transcript_kind='message'
                THEN e.header_json END AS header_json,
           coalesce(local.journal_position,0) AS journal_position,
           coalesce(local.native_reference_kind, CASE WHEN e.transcript_kind='message'
                   THEN 'message' ELSE 'fork_terminal' END) AS native_reference_kind,
           CASE WHEN local.position IS NOT NULL THEN local.native_reference_id
                WHEN e.transcript_kind='message' THEN e.message_id ELSE CAST(e.id AS TEXT) END AS native_reference_id,
           CASE WHEN local.position IS NOT NULL
                THEN local.transcript_rank + (SELECT count(*) FROM fork_transcript)
                ELSE (SELECT count(*) FROM fork_transcript WHERE position<=e.id) END AS transcript_rank
    FROM main.entries e LEFT JOIN main.visible_transcript local ON local.position=e.id
    WHERE e.id IN (SELECT position FROM main.visible_transcript UNION ALL SELECT position FROM fork_transcript);";

#[derive(Clone, PartialEq, Eq)]
struct FrozenParent {
    parent: ConversationId,
    ledger: u64,
    through: u64,
    journal: u64,
    projection: u64,
}

pub(super) struct History {
    pub addresses: crate::reading::InheritedAddresses,
    pub adopted_batches: Vec<std::ops::RangeInclusive<usize>>,
    pub projections: crate::projection::LineageProjections,
    pub completed_responses: Vec<crate::response::CompletedResponseProvenance>,
    pub turns: Vec<TurnReadingProvenance>,
    pub occupancy: Option<rustx_types::context::occupancy::ContextOccupancy>,
}

struct CachedHistory {
    database: Database,
    parent: FrozenParent,
    history: Arc<OnceLock<Result<Arc<History>, ConversationStoreError>>>,
}

static CACHE: Mutex<VecDeque<CachedHistory>> = Mutex::new(VecDeque::new());

fn shared_history(
    database: Database,
    parent: &FrozenParent,
    load: impl FnOnce() -> Result<Arc<History>, ConversationStoreError>,
) -> Result<Arc<History>, ConversationStoreError> {
    let slot = {
        let mut cache = CACHE.lock().expect("frozen tree history cache");
        let entry = cache
            .iter()
            .position(|entry| entry.database == database && entry.parent == *parent)
            .and_then(|index| cache.remove(index))
            .unwrap_or_else(|| CachedHistory {
                database,
                parent: parent.clone(),
                history: Arc::default(),
            });
        let slot = Arc::clone(&entry.history);
        cache.push_front(entry);
        cache.truncate(16);
        slot
    };
    let result = slot.get_or_init(load);
    if result.is_err() {
        CACHE
            .lock()
            .expect("frozen tree history cache")
            .retain(|entry| !Arc::ptr_eq(&slot, &entry.history));
    }
    result.clone()
}

impl FrozenParent {
    fn history(&self, cut: &LineageReadCut) -> Result<History, ConversationStoreError> {
        let end = usize::try_from(self.ledger).unwrap_or(usize::MAX);
        let canonical = &cut.canonical[..cut.canonical.len().min(end)];
        let retained: BTreeSet<_> = canonical.iter().map(super::MessageBlock::id).collect();
        let mut turns = cut.turns.clone();
        super::lineage::retain_turns(&mut turns, |id| retained.contains(id));
        turns.retain(|turn| {
            !turn.process_message_ids.is_empty() || turn.preceding_message_id.is_some()
        });
        let adopted_batches = cut
            .adopted_batches
            .iter()
            .filter(|batch| *batch.end() as u64 <= self.ledger)
            .cloned()
            .collect();
        let projections = cut.projections.through(self.ledger, self.projection)?;
        let completed_responses = cut
            .completed_responses
            .iter()
            .filter(|response| retained.contains(&response.closing_message_id))
            .cloned()
            .collect();
        let occupancy = crate::context_resources::inherit(&turns, canonical, &projections);
        Ok(History {
            addresses: cut.addresses.clone(),
            adopted_batches,
            projections,
            completed_responses,
            turns,
            occupancy,
        })
    }
}

pub(super) fn remember_parent(path: &Path, cut: &LineageReadCut, ledger: u64, projection: u64) {
    if let Ok(database) = Database::identify(path) {
        let parent = FrozenParent {
            parent: cut.conversation_id.clone(),
            ledger,
            through: cut.read_cut.through,
            journal: cut.read_cut.journal,
            projection,
        };
        let _ = shared_history(database, &parent, || parent.history(cut).map(Arc::new));
    }
}

pub(super) fn history(
    connection: &Connection,
) -> Result<Option<Arc<History>>, ConversationStoreError> {
    let parent = connection
        .query_row_cached(
            "SELECT p.key,c.record->>'$.parent_ledger',c.record->>'$.parent_observed_through',
                c.record->>'$.parent_journal',c.record->>'$.parent_projection'
         FROM conversations c LEFT JOIN conversations p ON p.id=c.parent_id AND p.id<c.id
         WHERE c.id=rustx_conversation_row() AND c.parent_id IS NOT NULL",
            [],
            |row| {
                Ok(FrozenParent {
                    parent: ConversationId::new(row.get::<_, String>(0)?),
                    ledger: row.get(1)?,
                    through: row.get(2)?,
                    journal: row.get(3)?,
                    projection: row.get(4)?,
                })
            },
        )
        .optional()
        .map_err(|error| sqlite_error(&error, "read tree fork parent"))?;
    let Some(parent) = parent else {
        return Ok(None);
    };
    let path = connection
        .path()
        .map(Path::new)
        .ok_or_else(|| storage("tree fork requires a Session store"))?;
    let database = Database::identify(path)?;
    shared_history(database, &parent, || {
        let store = SqliteConversationStore::open_fork_parent(parent.parent.clone(), path)?;
        store.read_transaction(|tx| {
            if parent.journal == 0
                && super::schema::unchanged_fork(
                    tx,
                    parent.through,
                    parent.ledger,
                    parent.projection,
                )?
            {
                return history(tx)?.ok_or_else(|| storage("unchanged fork has no parent"));
            }
            #[cfg(feature = "issue-387-profile")]
            super::session_profile::PARENT_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let cut = super::lineage::read_frozen(
                tx,
                &parent.parent,
                parent.ledger,
                parent.through,
                parent.journal,
            )?;
            parent.history(&cut).map(Arc::new)
        })
    })
    .map(Some)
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
        .and_then(|cut| cut.turns.iter().find(|turn| turn.id == id).cloned())
        .ok_or_else(|| storage("inherited terminal has no frozen turn"))
}

pub(super) fn process(
    connection: &Connection,
    cut: &crate::observation::ObservationReadCut,
    cursor: u64,
) -> Result<Option<crate::observation::turn::TurnProcessView>, ConversationStoreError> {
    Page::default()
        .read(connection, cut, cursor)
        .map(|(process, _)| process)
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
    Ok(history(connection)?.and_then(|cut| cut.completed_responses.get(index).cloned()))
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

pub(super) fn transcript_bounds(
    connection: &Connection,
    limit: i64,
) -> Result<(i64, i64), ConversationStoreError> {
    connection
        .query_row_cached(
            "WITH heads AS MATERIALIZED (
                SELECT c.id, c.visible_journal, (SELECT e.id FROM main.entries e INDEXED BY entries_visible_transcript
                    WHERE e.conversation_id=c.id AND e.id<=min(?1,c.through)
                      AND e.transcript_kind IS NOT NULL AND e.transcript_kind='message'
                      AND e.message_ordinal IS NOT NULL ORDER BY e.id DESC LIMIT 1) AS last
                FROM temp.fork_chain c
            ), messages AS (
                SELECT max(h.last) AS last, sum(m.transcript_rank -
                    (SELECT count(*) FROM main.entries x INDEXED BY entries_journal_kind_idx
                     WHERE x.conversation_id=h.id AND x.event_kind_key IN (
                        'attempt_cancelled','attempt_failed','attempt_timed_out','attempt_limit_exceeded',
                        'interaction_requested','interaction_settled','workflow_delivery_committed','configuration_applied')
                       AND x.wire_sequence<=h.visible_journal AND x.id<=h.last AND x.transcript_kind IS NOT NULL) -
                    (SELECT count(*) FROM main.entries x INDEXED BY entries_inherited_transcript
                     WHERE x.conversation_id=h.id AND x.transcript_kind='inherited_turn' AND x.id<=h.last)
                ) AS total FROM heads h CROSS JOIN main.entries m ON m.id=h.last
            ), terminals AS (
                SELECT max(id) AS last,count(*) AS total FROM temp.fork_terminals WHERE +id<=?1
            )
            SELECT max(coalesce(messages.last,0),coalesce(terminals.last,0)),
                   coalesce(messages.total,0)+terminals.total FROM messages,terminals",
            [limit],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|error| sqlite_error(&error, "read fork transcript boundary"))
}

pub(super) fn transcript_rank(
    connection: &Connection,
    position: u64,
) -> Result<u64, ConversationStoreError> {
    if position == 0 {
        return Ok(0);
    }
    let limit = super::seq_to_i64(position)?;
    let local:i64=connection.query_row_cached(
        "SELECT coalesce((SELECT transcript_rank FROM main.visible_transcript WHERE position=?1),0)",
        [limit], |row|row.get(0)
    ).map_err(|error|sqlite_error(&error,"read local transcript rank"))?;
    let inherited = if is_fork(connection)? {
        transcript_bounds(connection, limit)?.1
    } else {
        0
    };
    super::nonnegative(local + inherited, "read transcript rank")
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
         DROP VIEW IF EXISTS temp.inherited_transcript_candidates;
         DROP VIEW IF EXISTS temp.fork_terminals;
         DROP VIEW IF EXISTS temp.fork_attempt_terminals;
         DROP VIEW IF EXISTS temp.fork_seed_terminals;
         DROP VIEW IF EXISTS temp.fork_messages;
         DROP VIEW IF EXISTS temp.fork_entries;
         DROP VIEW IF EXISTS temp.fork_chain;"
    };
    connection
        .execute_batch(sql)
        .map_err(|error| sqlite_error(&error, "select Conversation Ledger views"))
}

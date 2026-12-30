use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};
use rustx_types::context::checkpoint::{CheckpointCandidate, CheckpointMessage};
use rustx_types::message::types::{AssistantContentBlock, ContentBlockIndex, MessageBlock};
use rustx_types::runtime::identity::{CheckpointId, ConversationId, MessageId, ToolId};
use rustx_types::tools::types::CODE_MODE_TOOL_ID;

use super::statements::FixedStatements;
use super::{
    SqliteConversationStore, count_conversation_store_open, decode, nonnegative, seq_to_i64,
    sqlite_error, storage,
};
use crate::ConversationStoreError;
use crate::history::{
    CanonicalHistoryPage, CanonicalHistoryRecord, CanonicalHistoryTailPage, CompactionRetirement,
    ConversationHistoryScope, LineageSegment, PhysicalConversationLineage, PhysicalMessageRecord,
    PhysicalMessageScanPage, RetiredPartition, RetiredTailStatus,
};

const IN_BATCH_SIZE: usize = 500;

const RESOLVED_HISTORY_MESSAGE_SQL: &str = "CASE
    WHEN seg.is_local = 0 AND m.context = 2 THEN rustx_inherited_context(m.message_json)
    WHEN m.tool_result_position IS NULL THEN m.message_json
    ELSE (
        SELECT json_set(m.message_json, '$.result', e.event_json->'$.event.result')
        FROM main.entries e
        WHERE e.conversation_id = m.conversation_id
          AND e.id = m.tool_result_position
          AND e.event_kind = 'tool_execution_completed'
          AND json_type(e.event_json, '$.event.result') = 'object'
          AND rustx_content_digest(e.event_json->'$.event.result') = m.record->>'$.tool_result.digest'
    )
END";

const RESOLVED_PHYSICAL_MESSAGE_SQL: &str = "CASE
    WHEN m.message_ordinal IS NULL THEN NULL
    WHEN m.tool_result_position IS NULL THEN m.message_json
    ELSE (
        SELECT json_set(m.message_json, '$.result', e.event_json->'$.event.result')
        FROM main.entries e
        WHERE e.conversation_id = m.conversation_id
          AND e.id = m.tool_result_position
          AND e.event_kind = 'tool_execution_completed'
          AND json_type(e.event_json, '$.event.result') = 'object'
          AND rustx_content_digest(e.event_json->'$.event.result') = m.record->>'$.tool_result.digest'
    )
END";

const PHYSICAL_FRONTIER_SQL: &str = "SELECT COALESCE((
    SELECT id FROM main.entries INDEXED BY entries_by_conversation
    WHERE conversation_id = rustx_conversation_row()
    ORDER BY id DESC LIMIT 1
), 0)";

const PROGRAMMATIC_CHILD_TOOL_IDS_SQL: &str =
    "SELECT DISTINCT json_extract(event_json, '$.event.tool_id')
FROM main.entries INDEXED BY entries_journal_programmatic_parent_idx
WHERE conversation_id = rustx_conversation_row()
  AND event_kind = 'native_tool_invocation'
  AND json_extract(event_json, '$.event.invocation_id.caller') = 'programmatic'
  AND json_extract(event_json, '$.event.invocation_id.parent.assistant_message_id') = ?1
  AND json_extract(event_json, '$.event.invocation_id.parent.block_index') = ?2
  AND json_extract(event_json, '$.event.tool_id') IS NOT NULL
ORDER BY 1 ASC";

fn validate_scope_owner(
    store: &SqliteConversationStore,
    scope: &ConversationHistoryScope,
) -> Result<(), ConversationStoreError> {
    if scope.conversation_id != store.conversation_id {
        return Err(ConversationStoreError::InvalidReference(format!(
            "history scope belongs to conversation {}, not {}",
            scope.conversation_id, store.conversation_id
        )));
    }
    Ok(())
}

fn active_segments(segments: &[LineageSegment]) -> Vec<&LineageSegment> {
    segments
        .iter()
        .filter(|segment| segment.entry_through > 0)
        .collect()
}

fn segments_cte(
    segments: &[&LineageSegment],
) -> Result<(String, Vec<Value>), ConversationStoreError> {
    let mut values_sql = String::new();
    let mut params = Vec::with_capacity(segments.len() * 3);
    for (index, segment) in segments.iter().enumerate() {
        if index > 0 {
            values_sql.push_str(", ");
        }
        let base = index * 3;
        let _ = write!(values_sql, "(?{}, ?{}, ?{})", base + 1, base + 2, base + 3);
        params.push(Value::Text(segment.conversation_id.as_str().to_owned()));
        params.push(Value::Integer(seq_to_i64(segment.entry_through)?));
        params.push(Value::Integer(i64::from(segment.is_local)));
    }
    let cte = format!(
        "WITH v(conv_key, entry_through, is_local) AS (VALUES {values_sql}),
        seg(conv_id, conv_key, entry_through, is_local) AS (
            SELECT c.id, c.key, v.entry_through, v.is_local
            FROM v
            JOIN main.conversations c ON c.key = v.conv_key
        )"
    );
    Ok((cte, params))
}

fn physical_frontier(connection: &Connection) -> Result<u64, ConversationStoreError> {
    let frontier: i64 = connection
        .query_row_cached(PHYSICAL_FRONTIER_SQL, [], |row| row.get(0))
        .map_err(|error| sqlite_error(&error, format!("read physical entry frontier: {error}")))?;
    nonnegative(frontier, "physical entry frontier")
}

pub(super) struct LedgerSegment {
    pub lineage: LineageSegment,
    pub row: i64,
    pub entry: u64,
    pub ordinal: u64,
}

pub(super) fn load_ledger_segments(
    tx: &Connection,
    verified_order: Option<i64>,
) -> Result<Vec<LedgerSegment>, ConversationStoreError> {
    let mut statement = tx.prepare_cached(
        "WITH RECURSIVE chain(depth, id, through) AS (
            SELECT 0, rustx_conversation_row(), NULL
            UNION ALL
            SELECT chain.depth + 1, c.parent_id, min(coalesce(chain.through, c.parent_through), c.parent_through)
            FROM chain JOIN main.conversations c ON c.id = chain.id
            WHERE c.parent_id IS NOT NULL
        )
        SELECT c.key, c.id, chain.depth, coalesce(chain.through, (
            SELECT coalesce(max(id),0) FROM main.entries INDEXED BY entries_by_conversation
            WHERE conversation_id=c.id
        )),
        CASE WHEN chain.depth=0 AND c.parent_id IS NULL AND m.id IS NOT NULL THEN (
            SELECT id FROM main.entries INDEXED BY entries_by_conversation
            WHERE conversation_id=c.id AND id>=m.id AND message_ordinal IS NOT NULL
            ORDER BY id DESC LIMIT 1
        ) ELSE coalesce(m.id,0) END, coalesce(m.message_ordinal,0),
        CASE WHEN m.id IS NULL THEN 1
             WHEN chain.depth = 0 THEN c.parent_id IS NULL OR (
                 m.id IS (
                     SELECT id FROM main.entries INDEXED BY entries_by_surface_revision
                     WHERE conversation_id=c.id AND surface_revision IS NOT NULL
                     ORDER BY surface_revision DESC LIMIT 1
                 ) AND (?1 IS rustx_conversation_row() OR NOT EXISTS (
                     SELECT 1 FROM main.entries INDEXED BY entries_by_conversation
                     WHERE conversation_id=c.id AND id>m.id AND message_ordinal IS NOT NULL
                 ))
             )
             WHEN ?1 IS rustx_conversation_row() THEN 1
             WHEN m.message_ordinal <= (
                 SELECT max(message_ordinal)/2 FROM main.entries INDEXED BY entries_message_ordinal
                 WHERE conversation_id=c.id AND message_ordinal IS NOT NULL
             ) THEN NOT EXISTS (
                 SELECT 1 FROM main.entries INDEXED BY entries_by_conversation
                 WHERE conversation_id=c.id AND id<=m.id AND message_ordinal>m.message_ordinal
             )
             ELSE NOT EXISTS (
                 SELECT 1 FROM main.entries INDEXED BY entries_message_ordinal
                 WHERE conversation_id=c.id AND message_ordinal>m.message_ordinal AND id<=m.id
             ) END,
        CASE WHEN c.parent_id IS NOT NULL AND m.id IS NOT NULL THEN (
            SELECT message_ordinal FROM main.entries INDEXED BY entries_message_ordinal
            WHERE conversation_id=c.id AND message_ordinal IS NOT NULL AND id<=m.id
            ORDER BY message_ordinal LIMIT 1
        ) END
        FROM chain JOIN main.conversations c ON c.id = chain.id
        LEFT JOIN main.entries m ON m.id = CASE WHEN chain.depth=0 THEN (
            SELECT id FROM main.entries INDEXED BY entries_message_ordinal
            WHERE conversation_id=c.id AND message_ordinal IS NOT NULL
            ORDER BY message_ordinal DESC LIMIT 1
        ) ELSE (
            SELECT id FROM main.entries INDEXED BY entries_by_conversation
            WHERE conversation_id=c.id AND id<=chain.through AND message_ordinal IS NOT NULL
            ORDER BY id DESC LIMIT 1
        ) END
        ORDER BY chain.depth DESC"
    ).map_err(|error| sqlite_error(&error, "prepare ledger segments"))?;
    let rows = statement
        .query_map([verified_order], |row| {
            let depth: usize = row.get(2)?;
            let consistent: bool = row.get(6)?;
            Ok((
                consistent,
                row.get::<_, Option<u64>>(7)?,
                LedgerSegment {
                    lineage: LineageSegment {
                        conversation_id: ConversationId::new(row.get::<_, String>(0)?),
                        is_local: depth == 0,
                        entry_through: row.get(3)?,
                    },
                    row: row.get(1)?,
                    entry: row.get(4)?,
                    ordinal: row.get(5)?,
                },
            ))
        })
        .map_err(|error| sqlite_error(&error, "query ledger segments"))?;
    let mut segments = Vec::new();
    let mut previous = 0;
    for row in rows {
        let (consistent, first, segment) =
            row.map_err(|error| sqlite_error(&error, "read ledger segment"))?;
        if !consistent || first.is_some_and(|ordinal| ordinal <= previous) {
            return Err(ConversationStoreError::InvalidReference(
                "message ordinals disagree with the fork frontier".into(),
            ));
        }
        previous = previous.max(segment.ordinal);
        segments.push(segment);
    }
    Ok(segments)
}

pub(super) struct CheckpointOriginals {
    pub id: CheckpointId,
    base_frontier: u64,
    ids: BTreeSet<MessageId>,
}

impl CheckpointOriginals {
    pub(super) fn verified(
        candidate: &CheckpointCandidate,
    ) -> Result<Arc<Self>, ConversationStoreError> {
        let mut ids = BTreeSet::new();
        for item in candidate.items.iter() {
            if let CheckpointMessage::Original(reference) = &item?.message {
                ids.insert(reference.message_id.clone());
            }
        }
        Ok(Arc::new(Self {
            id: candidate.checkpoint_id.clone(),
            base_frontier: candidate.base_frontier.0,
            ids,
        }))
    }
}

fn effective_head_checkpoint(
    tx: &Connection,
    owner: &super::history_cache::Owner,
    is_fork: bool,
) -> Result<Option<Arc<CheckpointOriginals>>, ConversationStoreError> {
    let local = super::projection::history_originals(tx, owner)?;
    if local.is_some() || !is_fork {
        return Ok(local);
    }
    Ok(super::forks::history(tx)?.and_then(|parent| parent.originals.clone()))
}

fn decode_canonical_row(
    scope: &ConversationHistoryScope,
    conv_key: String,
    entry_id: i64,
    message_ordinal: i64,
    stored_message_id: String,
    committed_at_ms: i64,
    resolved_json: Option<String>,
) -> Result<CanonicalHistoryRecord, ConversationStoreError> {
    let entry_id = nonnegative(entry_id, "history entry id")?;
    let message_ordinal = nonnegative(message_ordinal, "history message ordinal")?;
    let json = resolved_json.ok_or_else(|| {
        ConversationStoreError::InvalidReference(format!(
            "canonical message {stored_message_id} at entry {entry_id} failed indirect tool result verification"
        ))
    })?;
    let message: MessageBlock = decode(&json, "canonical history message")?;
    let actual_id = message.id();
    if actual_id.as_str() != stored_message_id {
        return Err(ConversationStoreError::InvalidReference(format!(
            "canonical history row {stored_message_id} contains message {actual_id}"
        )));
    }
    Ok(CanonicalHistoryRecord {
        source_conversation_id: ConversationId::new(conv_key),
        entry_id,
        message_ordinal,
        message_id: MessageId::new(stored_message_id),
        committed_at_ms,
        message,
        active: scope.is_ordinal_active(message_ordinal),
    })
}

fn merge_ranges(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    if ranges.is_empty() {
        return ranges;
    }
    ranges.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (lo, hi) in ranges {
        if let Some(last) = merged.last_mut()
            && lo <= last.1.saturating_add(1)
        {
            last.1 = last.1.max(hi);
            continue;
        }
        merged.push((lo, hi));
    }
    merged
}

#[derive(Clone, Copy)]
enum Selection<'a> {
    Range(u64, u64),
    Ordinals(&'a [u64]),
}

fn query_records(
    tx: &Connection,
    scope: &ConversationHistoryScope,
    active: &[&LineageSegment],
    selection: Selection<'_>,
) -> Result<Vec<CanonicalHistoryRecord>, ConversationStoreError> {
    let (cte, mut params) = segments_cte(active)?;
    let predicate = match selection {
        Selection::Range(lo, hi) => {
            params.push(Value::Integer(seq_to_i64(lo)?));
            params.push(Value::Integer(seq_to_i64(hi)?));
            "BETWEEN ? AND ?".to_owned()
        }
        Selection::Ordinals(ordinals) => {
            for &ordinal in ordinals {
                params.push(Value::Integer(seq_to_i64(ordinal)?));
            }
            format!(
                "IN ({})",
                std::iter::repeat_n("?", ordinals.len())
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
    };
    let sql = format!(
        "{cte}
        SELECT seg.conv_key, m.id, m.message_ordinal, m.message_id, m.at, {RESOLVED_HISTORY_MESSAGE_SQL}
        FROM seg
        CROSS JOIN main.entries m INDEXED BY entries_message_ordinal
          ON m.conversation_id = seg.conv_id
         AND m.message_ordinal IS NOT NULL
         AND m.message_ordinal {predicate}
        WHERE m.id <= seg.entry_through
        ORDER BY m.message_ordinal ASC"
    );
    let mut statement = tx
        .prepare_cached(&sql)
        .map_err(|error| sqlite_error(&error, format!("prepare history range read: {error}")))?;
    let rows = statement
        .query_map(params_from_iter(params), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })
        .map_err(|error| sqlite_error(&error, format!("query history range read: {error}")))?;
    let mut records = Vec::new();
    for row in rows {
        let (conv_key, entry_id, ordinal, msg_id, at, resolved_json) =
            row.map_err(|error| sqlite_error(&error, format!("read history row: {error}")))?;
        records.push(decode_canonical_row(
            scope,
            conv_key,
            entry_id,
            ordinal,
            msg_id,
            at,
            resolved_json,
        )?);
    }
    Ok(records)
}

fn programmatic_child_tools(
    tx: &Connection,
    message: &MessageBlock,
) -> Result<BTreeMap<ContentBlockIndex, Vec<ToolId>>, ConversationStoreError> {
    let mut targets: Vec<(&MessageId, ContentBlockIndex)> = Vec::new();
    match message {
        MessageBlock::Assistant(assistant) => {
            for (index, block) in assistant.content.iter().enumerate() {
                if matches!(
                    block,
                    AssistantContentBlock::ToolCall(call) if call.tool_id.as_str() == CODE_MODE_TOOL_ID
                ) {
                    let block_index = ContentBlockIndex::new(
                        u32::try_from(index).map_err(|_| storage("Tool block index overflow"))?,
                    );
                    targets.push((&assistant.id, block_index));
                }
            }
        }
        MessageBlock::Tool(tool) => {
            if tool.tool_id.as_str() == CODE_MODE_TOOL_ID {
                targets.push((
                    &tool.occurrence.assistant_message_id,
                    tool.occurrence.block_index,
                ));
            }
        }
        MessageBlock::User(_) => {}
    }
    let mut result = BTreeMap::new();
    if targets.is_empty() {
        return Ok(result);
    }
    let mut statement = tx
        .prepare_cached(PROGRAMMATIC_CHILD_TOOL_IDS_SQL)
        .map_err(|error| {
            sqlite_error(&error, format!("prepare programmatic child tools: {error}"))
        })?;
    for (assistant_id, block_index) in targets {
        let rows = statement
            .query_map(
                rusqlite::params![assistant_id.as_str(), block_index.get()],
                |row| row.get::<_, String>(0),
            )
            .map_err(|error| {
                sqlite_error(&error, format!("query programmatic child tools: {error}"))
            })?;
        let mut tool_ids = Vec::new();
        for row in rows {
            let id = row.map_err(|error| {
                sqlite_error(&error, format!("read programmatic child tool id: {error}"))
            })?;
            tool_ids.push(ToolId::new(id));
        }
        if !tool_ids.is_empty() {
            result.insert(block_index, tool_ids);
        }
    }
    Ok(result)
}

#[derive(Clone, Copy)]
enum OrdinalPage {
    Range,
    Retirement,
    Tail { last_retired_entry: u64 },
}

fn visit_page(
    tx: &Connection,
    segment: &LineageSegment,
    lo: u64,
    hi: u64,
    page: OrdinalPage,
    mut visit: impl FnMut(u64, u64) -> bool,
) -> Result<(), ConversationStoreError> {
    let (direction, upper) = match page {
        OrdinalPage::Range if segment.is_local => ("ASC", "?4"),
        OrdinalPage::Range => (
            "ASC",
            "min(?4, (SELECT message_ordinal FROM main.entries INDEXED BY entries_by_conversation
                      WHERE conversation_id=(SELECT id FROM main.conversations WHERE key=?1)
                        AND id<=?2 AND message_ordinal IS NOT NULL
                      ORDER BY id DESC LIMIT 1))",
        ),
        OrdinalPage::Retirement => ("DESC", "?4"),
        OrdinalPage::Tail { .. } => (
            "DESC",
            "min(?4, (SELECT message_ordinal FROM main.entries WHERE id=?5))",
        ),
    };
    let sql = format!(
        "SELECT message_ordinal, id FROM main.entries INDEXED BY entries_message_ordinal
         WHERE conversation_id=(SELECT id FROM main.conversations WHERE key=?1)
           AND id<=?2 AND message_ordinal BETWEEN ?3 AND {upper}
         ORDER BY message_ordinal {direction}"
    );
    let mut statement = tx
        .prepare_cached(&sql)
        .map_err(|error| sqlite_error(&error, "prepare history ordinal page"))?;
    let conversation = segment.conversation_id.as_str();
    let through = segment.entry_through;
    let bindings: &[&dyn rusqlite::ToSql] = match &page {
        OrdinalPage::Tail { last_retired_entry } => {
            &[&conversation, &through, &lo, &hi, last_retired_entry]
        }
        _ => &[&conversation, &through, &lo, &hi],
    };
    let rows = statement
        .query_map(bindings, |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|error| sqlite_error(&error, "query history ordinal page"))?;
    for row in rows {
        let (ordinal, entry) =
            row.map_err(|error| sqlite_error(&error, "read history ordinal page"))?;
        if !visit(ordinal, entry) {
            break;
        }
    }
    Ok(())
}

fn page_records(
    tx: &Connection,
    scope: &ConversationHistoryScope,
    active: &[&LineageSegment],
    ordinals: &[u64],
) -> Result<Vec<CanonicalHistoryRecord>, ConversationStoreError> {
    let mut records = Vec::with_capacity(ordinals.len());
    for chunk in ordinals.chunks(IN_BATCH_SIZE) {
        let lo = chunk[0];
        let hi = chunk[chunk.len() - 1];
        let selection = if hi - lo + 1 == chunk.len() as u64 {
            Selection::Range(lo, hi)
        } else {
            Selection::Ordinals(chunk)
        };
        records.extend(query_records(tx, scope, active, selection)?);
    }
    Ok(records)
}

fn capture_compaction_retirement(
    tx: &Connection,
    active: &[&LineageSegment],
    ends: &[LedgerSegment],
    readable_end_ordinal: u64,
    checkpoint: &CheckpointOriginals,
) -> Result<(Option<CheckpointId>, CompactionRetirement), ConversationStoreError> {
    let base_frontier = checkpoint.base_frontier;
    if base_frontier > readable_end_ordinal {
        return Err(ConversationStoreError::InvalidReference(
            "checkpoint base exceeds readable canonical frontier".into(),
        ));
    }
    let mut checkpoint_original_ids: BTreeSet<_> =
        checkpoint.ids.iter().map(MessageId::as_str).collect();
    let mut originals = BTreeSet::new();
    let ids: Vec<_> = checkpoint_original_ids.iter().copied().collect();
    for (id, ordinal) in lookup_ordinals(tx, active, base_frontier, &ids)? {
        if !checkpoint_original_ids.remove(id.as_str()) || !originals.insert(ordinal) {
            return Err(ConversationStoreError::InvalidReference(
                "ambiguous checkpoint Original dependency".into(),
            ));
        }
    }
    if !checkpoint_original_ids.is_empty() {
        return Err(ConversationStoreError::InvalidReference(
            "missing checkpoint Original dependency".into(),
        ));
    }
    let mut retired_entry_ends = BTreeMap::new();
    let mut last = 0;
    for end in ends.iter().filter(|end| end.ordinal > 0) {
        visit_page(
            tx,
            &end.lineage,
            1,
            end.ordinal.min(base_frontier),
            OrdinalPage::Retirement,
            |ordinal, entry| {
                if originals.contains(&ordinal) {
                    return true;
                }
                last = last.max(ordinal);
                retired_entry_ends.insert(end.lineage.conversation_id.clone(), entry);
                false
            },
        )?;
    }
    let retired_partition = RetiredPartition::from_originals(base_frontier, originals, last);
    let checkpoint_id = checkpoint.id.clone();
    Ok((
        Some(checkpoint_id.clone()),
        CompactionRetirement::Compacted {
            checkpoint_id,
            base_frontier,
            retired_entry_ends,
            retired_partition,
        },
    ))
}

pub(super) fn capture_history_scope(
    store: &SqliteConversationStore,
) -> Result<ConversationHistoryScope, ConversationStoreError> {
    store.read_transaction(|tx| {
        let ends = store.conn.history_cache.ledger_segments(tx)?;
        let is_fork = ends.len() > 1;
        let readable_end_entry = ends.iter().map(|end| end.entry).max().unwrap_or_default();
        let readable_end_ordinal = ends.iter().map(|end| end.ordinal).max().unwrap_or_default();
        let (checkpoint_id, retirement) =
            match effective_head_checkpoint(tx, &store.conn.history_cache, is_fork)? {
                None => (None, CompactionRetirement::NoCompaction),
                Some(checkpoint) => {
                    let active = ends
                        .iter()
                        .map(|end| &end.lineage)
                        .filter(|segment| segment.entry_through > 0)
                        .collect::<Vec<_>>();
                    capture_compaction_retirement(
                        tx,
                        &active,
                        &ends,
                        readable_end_ordinal,
                        &checkpoint,
                    )?
                }
            };
        Ok(ConversationHistoryScope {
            conversation_id: store.conversation_id.clone(),
            checkpoint_id,
            readable_end_entry,
            readable_end_ordinal,
            segments: ends.into_iter().map(|end| end.lineage).collect(),
            retirement,
        })
    })
}

pub(super) fn read_history_items(
    store: &SqliteConversationStore,
    scope: &ConversationHistoryScope,
    message_ids: &[MessageId],
    around: usize,
) -> Result<Vec<CanonicalHistoryRecord>, ConversationStoreError> {
    validate_scope_owner(store, scope)?;
    let active = active_segments(&scope.segments);
    if message_ids.is_empty() || scope.readable_end_ordinal == 0 || active.is_empty() {
        return Ok(Vec::new());
    }
    let ids = unique_ids(message_ids);
    let around = u64::try_from(around).unwrap_or(u64::MAX);
    store.read_transaction(|tx| {
        let ranges = lookup_ordinals(tx, &active, scope.readable_end_ordinal, &ids)?
            .into_iter()
            .map(|(_, ordinal)| {
                (
                    ordinal.saturating_sub(around).max(1),
                    ordinal
                        .saturating_add(around)
                        .min(scope.readable_end_ordinal),
                )
            })
            .collect();
        let mut records = Vec::new();
        for (lo, hi) in merge_ranges(ranges) {
            records.extend(query_records(tx, scope, &active, Selection::Range(lo, hi))?);
        }
        Ok(records)
    })
}

pub(super) fn read_history_range(
    store: &SqliteConversationStore,
    scope: &ConversationHistoryScope,
    from_ordinal: Option<u64>,
    to_ordinal: Option<u64>,
    after_ordinal: Option<u64>,
    limit: usize,
) -> Result<CanonicalHistoryPage, ConversationStoreError> {
    validate_scope_owner(store, scope)?;
    let active = active_segments(&scope.segments);
    let hi = to_ordinal.map_or(scope.readable_end_ordinal, |to| {
        to.min(scope.readable_end_ordinal)
    });
    let mut lo = from_ordinal.unwrap_or(1).max(1);
    if let Some(after) = after_ordinal {
        if after >= hi {
            return Ok(CanonicalHistoryPage {
                records: Vec::new(),
                next_after_ordinal: None,
                has_more: false,
            });
        }
        lo = lo.max(after + 1);
    }
    if limit == 0 || lo > hi || active.is_empty() {
        return Ok(CanonicalHistoryPage {
            records: Vec::new(),
            next_after_ordinal: None,
            has_more: false,
        });
    }
    store.read_transaction(|tx| {
        let mut ordinals = Vec::new();
        for segment in &active {
            visit_page(tx, segment, lo, hi, OrdinalPage::Range, |ordinal, _| {
                ordinals.push(ordinal);
                ordinals.len() <= limit
            })?;
            if ordinals.len() > limit {
                break;
            }
        }
        let has_more = ordinals.len() > limit;
        ordinals.truncate(limit);
        let records = page_records(tx, scope, &active, &ordinals)?;
        let next_after_ordinal = has_more
            .then(|| records.last().map(|record| record.message_ordinal))
            .flatten();
        Ok(CanonicalHistoryPage {
            records,
            next_after_ordinal,
            has_more,
        })
    })
}

fn unique_ids(message_ids: &[MessageId]) -> Vec<&str> {
    message_ids
        .iter()
        .map(MessageId::as_str)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

pub(super) fn resolve_history_ordinals(
    store: &SqliteConversationStore,
    scope: &ConversationHistoryScope,
    message_ids: &[MessageId],
) -> Result<BTreeMap<MessageId, u64>, ConversationStoreError> {
    validate_scope_owner(store, scope)?;
    let active = active_segments(&scope.segments);
    if message_ids.is_empty() || scope.readable_end_ordinal == 0 || active.is_empty() {
        return Ok(BTreeMap::new());
    }
    let ids = unique_ids(message_ids);
    store.read_transaction(|tx| {
        Ok(
            lookup_ordinals(tx, &active, scope.readable_end_ordinal, &ids)?
                .into_iter()
                .collect(),
        )
    })
}

fn lookup_ordinals(
    tx: &Connection,
    active: &[&LineageSegment],
    end: u64,
    unique_ids: &[&str],
) -> Result<Vec<(MessageId, u64)>, ConversationStoreError> {
    if end == 0 || active.is_empty() {
        return Ok(Vec::new());
    }
    let mut resolved = Vec::with_capacity(unique_ids.len());
    for chunk in unique_ids.chunks(IN_BATCH_SIZE) {
        let (cte, mut params) = segments_cte(active)?;
        params.extend(chunk.iter().map(|&id| Value::Text(id.to_owned())));
        params.push(Value::Integer(seq_to_i64(end)?));
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "{cte}
                SELECT m.message_id, m.message_ordinal
                FROM seg
                CROSS JOIN main.entries m INDEXED BY entries_message_id
                  ON m.conversation_id = seg.conv_id
                 AND m.message_id IN ({placeholders})
                WHERE m.id <= seg.entry_through
                  AND m.message_ordinal IS NOT NULL
                  AND m.message_ordinal <= ?"
        );
        let mut statement = tx.prepare_cached(&sql).map_err(|error| {
            sqlite_error(&error, format!("prepare history ordinal lookup: {error}"))
        })?;
        let rows = statement
            .query_map(params_from_iter(params), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|error| {
                sqlite_error(&error, format!("query history ordinal lookup: {error}"))
            })?;
        for row in rows {
            let (msg_id, ordinal) = row.map_err(|error| {
                sqlite_error(&error, format!("read history ordinal lookup row: {error}"))
            })?;
            let ordinal = nonnegative(ordinal, "history lookup ordinal")?;
            if ordinal >= 1 {
                resolved.push((MessageId::new(msg_id), ordinal));
            }
        }
    }
    Ok(resolved)
}

pub(super) fn read_history_tail(
    store: &SqliteConversationStore,
    scope: &ConversationHistoryScope,
    count: usize,
) -> Result<CanonicalHistoryTailPage, ConversationStoreError> {
    validate_scope_owner(store, scope)?;
    let CompactionRetirement::Compacted {
        base_frontier,
        retired_entry_ends,
        ..
    } = &scope.retirement
    else {
        return Ok(CanonicalHistoryTailPage {
            status: RetiredTailStatus::NoCompaction,
            records: Vec::new(),
        });
    };
    let active = active_segments(&scope.segments);
    let hi = scope.readable_end_ordinal.min(*base_frontier);
    store.read_transaction(|tx| {
        let mut ordinals = Vec::new();
        for segment in active.iter().rev() {
            let Some(&last_retired_entry) = retired_entry_ends.get(&segment.conversation_id) else {
                continue;
            };
            visit_page(
                tx,
                segment,
                1,
                hi,
                OrdinalPage::Tail { last_retired_entry },
                |ordinal, _| {
                    if scope.is_ordinal_retired(ordinal) {
                        ordinals.push(ordinal);
                    }
                    ordinals.len() < count.max(1)
                },
            )?;
            if ordinals.len() >= count.max(1) {
                break;
            }
        }
        let status = if ordinals.is_empty() {
            RetiredTailStatus::EmptyRetiredSet
        } else {
            RetiredTailStatus::Available
        };
        ordinals.truncate(count);
        ordinals.reverse();
        Ok(CanonicalHistoryTailPage {
            status,
            records: page_records(tx, scope, &active, &ordinals)?,
        })
    })
}

struct PhysicalBatchResult {
    examined_through: u64,
    entries_examined: usize,
    records: Vec<PhysicalMessageRecord>,
    bytes_scanned: usize,
    truncated_by_bytes: bool,
}

fn scan_physical_batch(
    tx: &Connection,
    conversation_id: &ConversationId,
    after_entry_id: u64,
    frontier: u64,
    max_entries: usize,
    max_bytes: usize,
) -> Result<PhysicalBatchResult, ConversationStoreError> {
    let limit = i64::try_from(max_entries)
        .map_err(|_| storage("physical scan entry limit is not representable"))?;
    let sql = format!(
        "SELECT m.id, m.message_ordinal, m.message_id, m.at, {RESOLVED_PHYSICAL_MESSAGE_SQL}
         FROM main.entries m INDEXED BY entries_by_conversation
         WHERE m.conversation_id = rustx_conversation_row()
           AND m.id > ?1 AND m.id <= ?2
         ORDER BY m.id ASC
         LIMIT ?3"
    );
    let mut statement = tx
        .prepare_cached(&sql)
        .map_err(|error| sqlite_error(&error, format!("prepare physical scan: {error}")))?;
    let mut rows = statement
        .query(rusqlite::params![
            seq_to_i64(after_entry_id)?,
            seq_to_i64(frontier)?,
            limit
        ])
        .map_err(|error| sqlite_error(&error, format!("query physical scan: {error}")))?;
    let mut examined_through = after_entry_id;
    let mut entries_examined = 0_usize;
    let mut accumulated_bytes = 0_usize;
    let mut truncated_by_bytes = false;
    let mut records = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| sqlite_error(&error, format!("read physical scan row: {error}")))?
    {
        let entry_id = nonnegative(
            row.get::<_, i64>(0)
                .map_err(|error| sqlite_error(&error, format!("decode entry id: {error}")))?,
            "physical entry id",
        )?;
        let ordinal: Option<i64> = row
            .get(1)
            .map_err(|error| sqlite_error(&error, format!("decode message ordinal: {error}")))?;
        let Some(ordinal) = ordinal else {
            examined_through = entry_id;
            entries_examined = entries_examined.saturating_add(1);
            continue;
        };
        let message_ordinal = nonnegative(ordinal, "physical message ordinal")?;
        let stored_message_id: String = row
            .get(2)
            .map_err(|error| sqlite_error(&error, format!("decode message id: {error}")))?;
        let committed_at_ms: i64 = row
            .get(3)
            .map_err(|error| sqlite_error(&error, format!("decode commit timestamp: {error}")))?;
        let resolved_json: Option<String> = row
            .get(4)
            .map_err(|error| sqlite_error(&error, format!("decode resolved message: {error}")))?;
        let json = resolved_json.ok_or_else(|| {
            ConversationStoreError::InvalidReference(format!(
                "physical message {stored_message_id} at entry {entry_id} failed indirect tool result verification"
            ))
        })?;
        if !records.is_empty() && accumulated_bytes.saturating_add(json.len()) > max_bytes {
            truncated_by_bytes = true;
            break;
        }
        let message: MessageBlock = decode(&json, "physical canonical message")?;
        let actual_id = message.id();
        if actual_id.as_str() != stored_message_id {
            return Err(ConversationStoreError::InvalidReference(format!(
                "physical message row {stored_message_id} contains message {actual_id}"
            )));
        }
        let programmatic_child_tool_ids = programmatic_child_tools(tx, &message)?;
        accumulated_bytes = accumulated_bytes.saturating_add(json.len());
        examined_through = entry_id;
        entries_examined = entries_examined.saturating_add(1);
        records.push(PhysicalMessageRecord {
            source_conversation_id: conversation_id.clone(),
            entry_id,
            message_ordinal,
            message_id: MessageId::new(stored_message_id),
            committed_at_ms,
            message,
            programmatic_child_tool_ids,
        });
    }
    Ok(PhysicalBatchResult {
        examined_through,
        entries_examined,
        records,
        bytes_scanned: accumulated_bytes,
        truncated_by_bytes,
    })
}

impl SqliteConversationStore {
    /// Opens an existing conversation (including retired ancestors) strictly read-only
    /// for physical scanning without mutating the store or opening a separate file descriptor.
    pub fn open_physical_reader(
        conversation_id: ConversationId,
        path: &Path,
        deadline: Option<Instant>,
    ) -> Result<Self, ConversationStoreError> {
        count_conversation_store_open();
        let connection = super::schema::open_readonly_wal_connection(path, deadline)?;
        let row = super::schema::conversation_row(&connection, &conversation_id, true)?;
        super::schema::from_bound_connection(conversation_id, connection, row)
    }

    /// Reads physical lineage metadata for every conversation row (including retired ancestors)
    /// using a short-lived read-only SQLite connection.
    pub fn physical_conversation_lineages(
        path: &Path,
        deadline: Option<Instant>,
    ) -> Result<Vec<PhysicalConversationLineage>, ConversationStoreError> {
        count_conversation_store_open();
        let connection = super::schema::open_readonly_wal_connection(path, deadline)?;
        let tx = connection
            .unchecked_transaction()
            .map_err(|error| sqlite_error(&error, error.to_string()))?;
        let mut statement = tx
            .prepare(
                "SELECT c.key, p.key, c.parent_through, c.retired_at IS NOT NULL,
                        COALESCE((
                            SELECT e.id FROM main.entries e INDEXED BY entries_by_conversation
                            WHERE e.conversation_id = c.id
                            ORDER BY e.id DESC LIMIT 1
                        ), 0)
                 FROM main.conversations c
                 LEFT JOIN main.conversations p ON p.id = c.parent_id
                 WHERE json_type(c.record, '$.event_seq') = 'integer'
                 ORDER BY c.id ASC",
            )
            .map_err(|error| {
                sqlite_error(
                    &error,
                    format!("prepare physical conversation lineages: {error}"),
                )
            })?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, bool>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })
            .map_err(|error| {
                sqlite_error(
                    &error,
                    format!("query physical conversation lineages: {error}"),
                )
            })?;
        let mut lineages = Vec::new();
        for row in rows {
            let (conv_key, parent_key, parent_through, retired, frontier) =
                row.map_err(|error| {
                    sqlite_error(
                        &error,
                        format!("read physical conversation lineage: {error}"),
                    )
                })?;
            lineages.push(PhysicalConversationLineage {
                conversation_id: ConversationId::new(conv_key),
                parent_conversation_id: parent_key.map(ConversationId::new),
                parent_through_entry: parent_through
                    .map(|value| nonnegative(value, "parent through entry"))
                    .transpose()?,
                retired,
                physical_entry_frontier: nonnegative(frontier, "physical entry frontier")?,
            });
        }
        Ok(lineages)
    }

    /// Scans only physically owned canonical message rows in `main.entries`,
    /// advancing safely across journal-only gaps and detecting store rewinds.
    pub fn scan_physical_messages(
        &self,
        after_entry_id: u64,
        max_entries: usize,
        max_bytes: usize,
    ) -> Result<PhysicalMessageScanPage, ConversationStoreError> {
        self.scan_physical_messages_through(after_entry_id, None, max_entries, max_bytes)
    }

    /// Scans physically owned canonical message rows up to `min(physical_frontier, through_entry_id)`.
    ///
    /// Still reports `rewound = true` whenever `after_entry_id > physical_frontier`.
    pub fn scan_physical_messages_through(
        &self,
        after_entry_id: u64,
        through_entry_id: Option<u64>,
        max_entries: usize,
        max_bytes: usize,
    ) -> Result<PhysicalMessageScanPage, ConversationStoreError> {
        self.read_transaction(|tx| {
            let frontier = physical_frontier(tx)?;
            if after_entry_id > frontier {
                return Ok(PhysicalMessageScanPage {
                    conversation_id: self.conversation_id.clone(),
                    after_entry_id,
                    examined_through: frontier,
                    physical_frontier: frontier,
                    rewound: true,
                    records: Vec::new(),
                    entries_examined: 0,
                    bytes_scanned: 0,
                    truncated_by_bytes: false,
                    has_more: false,
                });
            }
            let effective_frontier = through_entry_id.map_or(frontier, |tf| tf.min(frontier));
            if max_entries == 0 || after_entry_id >= effective_frontier {
                return Ok(PhysicalMessageScanPage {
                    conversation_id: self.conversation_id.clone(),
                    after_entry_id,
                    examined_through: after_entry_id,
                    physical_frontier: frontier,
                    rewound: false,
                    records: Vec::new(),
                    entries_examined: 0,
                    bytes_scanned: 0,
                    truncated_by_bytes: false,
                    has_more: after_entry_id < effective_frontier,
                });
            }
            let batch = scan_physical_batch(
                tx,
                &self.conversation_id,
                after_entry_id,
                effective_frontier,
                max_entries,
                max_bytes,
            )?;
            Ok(PhysicalMessageScanPage {
                conversation_id: self.conversation_id.clone(),
                after_entry_id,
                examined_through: batch.examined_through,
                physical_frontier: frontier,
                rewound: false,
                records: batch.records,
                entries_examined: batch.entries_examined,
                bytes_scanned: batch.bytes_scanned,
                truncated_by_bytes: batch.truncated_by_bytes,
                has_more: batch.examined_through < effective_frontier,
            })
        })
    }
}

#[cfg(test)]
mod tests;

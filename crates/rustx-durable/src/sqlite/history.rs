use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};
use rustx_types::context::checkpoint::CheckpointMessage;
use rustx_types::message::types::{AssistantContentBlock, ContentBlockIndex, MessageBlock};
use rustx_types::runtime::identity::{ConversationId, MessageId, ToolId};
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
    PhysicalMessageScanPage, RetiredPartition, RetiredTailStatus, classify_retired_partition,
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

fn ancestor_segments(tx: &Connection) -> Result<Vec<LineageSegment>, ConversationStoreError> {
    let mut statement = tx
        .prepare_cached(
            "WITH RECURSIVE chain(depth, id, key, through) AS (
                SELECT 1, p.id, p.key, c.parent_through
                FROM main.conversations c
                JOIN main.conversations p ON p.id = c.parent_id
                WHERE c.id = rustx_conversation_row() AND c.parent_id IS NOT NULL
                UNION ALL
                SELECT chain.depth + 1, p.id, p.key, min(chain.through, c.parent_through)
                FROM chain
                JOIN main.conversations c ON c.id = chain.id
                JOIN main.conversations p ON p.id = c.parent_id
                WHERE c.parent_id IS NOT NULL
            )
            SELECT key, through FROM chain ORDER BY depth DESC",
        )
        .map_err(|error| sqlite_error(&error, format!("prepare lineage segments: {error}")))?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(|error| sqlite_error(&error, format!("query lineage segments: {error}")))?;
    let mut segments = Vec::new();
    for row in rows {
        let (key, through) =
            row.map_err(|error| sqlite_error(&error, format!("read lineage segment: {error}")))?;
        segments.push(LineageSegment {
            conversation_id: ConversationId::new(key),
            entry_through: nonnegative(through, "ancestor entry cutoff")?,
            is_local: false,
        });
    }
    Ok(segments)
}

fn physical_frontier(connection: &Connection) -> Result<u64, ConversationStoreError> {
    let frontier: i64 = connection
        .query_row_cached(PHYSICAL_FRONTIER_SQL, [], |row| row.get(0))
        .map_err(|error| sqlite_error(&error, format!("read physical entry frontier: {error}")))?;
    nonnegative(frontier, "physical entry frontier")
}

fn readable_bounds(
    tx: &Connection,
    segments: &[LineageSegment],
) -> Result<(u64, u64), ConversationStoreError> {
    let active = active_segments(segments);
    if active.is_empty() {
        return Ok((0, 0));
    }
    let (cte, params) = segments_cte(&active)?;
    let sql = format!(
        "{cte}
        SELECT COALESCE(MAX(m.id), 0), COALESCE(MAX(m.message_ordinal), 0)
        FROM seg
        CROSS JOIN main.entries m INDEXED BY entries_message_ordinal
          ON m.conversation_id = seg.conv_id
         AND m.message_ordinal IS NOT NULL
        WHERE m.id <= seg.entry_through"
    );
    let (entry, ordinal): (i64, i64) = tx
        .query_row(&sql, params_from_iter(params), |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(|error| sqlite_error(&error, format!("read lineage bounds: {error}")))?;
    Ok((
        nonnegative(entry, "readable end entry")?,
        nonnegative(ordinal, "readable end ordinal")?,
    ))
}

fn effective_head_checkpoint(
    tx: &Connection,
    is_fork: bool,
) -> Result<Option<crate::projection::ProjectionCheckpoint>, ConversationStoreError> {
    if let Some(checkpoint) = super::projection::head(tx)? {
        return Ok(Some(checkpoint));
    }
    if !is_fork {
        return Ok(None);
    }
    let Some(history) = super::forks::history(tx)? else {
        return Ok(None);
    };
    let mut last = None;
    for item in history.projections.iter() {
        last = Some(item?);
    }
    Ok(last)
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

fn query_records_in_range(
    tx: &Connection,
    scope: &ConversationHistoryScope,
    active: &[&LineageSegment],
    lo: u64,
    hi: u64,
    order: &str,
    limit: Option<i64>,
) -> Result<Vec<CanonicalHistoryRecord>, ConversationStoreError> {
    if active.is_empty() || lo > hi {
        return Ok(Vec::new());
    }
    let (cte, mut params) = segments_cte(active)?;
    let lo_idx = params.len() + 1;
    params.push(Value::Integer(seq_to_i64(lo)?));
    let hi_idx = params.len() + 1;
    params.push(Value::Integer(seq_to_i64(hi)?));
    let limit_clause = if let Some(limit) = limit {
        let limit_idx = params.len() + 1;
        params.push(Value::Integer(limit));
        format!(" LIMIT ?{limit_idx}")
    } else {
        String::new()
    };
    let sql = format!(
        "{cte}
        SELECT seg.conv_key, m.id, m.message_ordinal, m.message_id, m.at, {RESOLVED_HISTORY_MESSAGE_SQL}
        FROM seg
        CROSS JOIN main.entries m INDEXED BY entries_message_ordinal
          ON m.conversation_id = seg.conv_id
         AND m.message_ordinal IS NOT NULL
         AND m.message_ordinal >= ?{lo_idx}
         AND m.message_ordinal <= ?{hi_idx}
        WHERE m.id <= seg.entry_through
        ORDER BY m.message_ordinal {order}{limit_clause}"
    );
    let mut statement = tx
        .prepare(&sql)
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

fn load_records_by_ordinals(
    tx: &Connection,
    scope: &ConversationHistoryScope,
    active: &[&LineageSegment],
    ordinals: &[u64],
) -> Result<Vec<CanonicalHistoryRecord>, ConversationStoreError> {
    if active.is_empty() || ordinals.is_empty() {
        return Ok(Vec::new());
    }
    let mut records = Vec::with_capacity(ordinals.len());
    for chunk in ordinals.chunks(IN_BATCH_SIZE) {
        let (cte, mut params) = segments_cte(active)?;
        let mut placeholders = String::new();
        for (index, ordinal) in chunk.iter().enumerate() {
            if index > 0 {
                placeholders.push_str(", ");
            }
            let idx = params.len() + 1;
            params.push(Value::Integer(seq_to_i64(*ordinal)?));
            let _ = write!(placeholders, "?{idx}");
        }
        let sql = format!(
            "{cte}
            SELECT seg.conv_key, m.id, m.message_ordinal, m.message_id, m.at, {RESOLVED_HISTORY_MESSAGE_SQL}
            FROM seg
            CROSS JOIN main.entries m INDEXED BY entries_message_ordinal
              ON m.conversation_id = seg.conv_id
             AND m.message_ordinal IN ({placeholders})
            WHERE m.id <= seg.entry_through
            ORDER BY m.message_ordinal ASC"
        );
        let mut statement = tx.prepare(&sql).map_err(|error| {
            sqlite_error(&error, format!("prepare history ordinal read: {error}"))
        })?;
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
            .map_err(|error| {
                sqlite_error(&error, format!("query history ordinal read: {error}"))
            })?;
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

fn capture_compaction_retirement(
    tx: &Connection,
    segments: &[LineageSegment],
    readable_end_ordinal: u64,
    checkpoint: crate::projection::ProjectionCheckpoint,
) -> Result<
    (
        Option<rustx_types::runtime::identity::CheckpointId>,
        CompactionRetirement,
    ),
    ConversationStoreError,
> {
    let base_frontier = checkpoint.candidate.base_frontier.0;
    if base_frontier > readable_end_ordinal {
        return Err(ConversationStoreError::InvalidReference(
            "checkpoint base exceeds readable canonical frontier".into(),
        ));
    }
    let mut checkpoint_original_ids = BTreeSet::new();
    for item in checkpoint.candidate.items.iter() {
        let item = item?;
        if let CheckpointMessage::Original(reference) = &item.message {
            checkpoint_original_ids.insert(reference.message_id.clone());
        }
    }
    let mut checkpoint_original_ordinals = BTreeSet::new();
    let mut membership_rows = Vec::new();
    let mut retired_entry_ends = BTreeMap::new();
    let active = active_segments(segments);
    if base_frontier > 0 && !active.is_empty() {
        let (cte, mut params) = segments_cte(&active)?;
        let base_idx = params.len() + 1;
        params.push(Value::Integer(seq_to_i64(base_frontier)?));
        let sql = format!(
            "{cte}
            SELECT m.message_ordinal, m.message_id, seg.conv_key, m.id
            FROM seg
            CROSS JOIN main.entries m INDEXED BY entries_message_ordinal
              ON m.conversation_id = seg.conv_id
             AND m.message_ordinal IS NOT NULL
             AND m.message_ordinal <= ?{base_idx}
            WHERE m.id <= seg.entry_through
            ORDER BY m.message_ordinal ASC"
        );
        let mut statement = tx.prepare(&sql).map_err(|error| {
            sqlite_error(
                &error,
                format!("prepare compaction membership scan: {error}"),
            )
        })?;
        let rows = statement
            .query_map(params_from_iter(params), |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, u64>(3)?,
                ))
            })
            .map_err(|error| {
                sqlite_error(&error, format!("query compaction membership scan: {error}"))
            })?;
        for row in rows {
            let (ordinal, msg_id, key, entry) = row.map_err(|error| {
                sqlite_error(&error, format!("read compaction membership row: {error}"))
            })?;
            let ordinal = nonnegative(ordinal, "compaction membership ordinal")?;
            let is_active = checkpoint_original_ids.contains(&MessageId::new(msg_id));
            if is_active {
                checkpoint_original_ordinals.insert(ordinal);
            } else {
                retired_entry_ends.insert(ConversationId::new(key), entry);
            }
            membership_rows.push((ordinal, is_active));
        }
    }
    if checkpoint_original_ordinals.len() != checkpoint_original_ids.len() {
        return Err(ConversationStoreError::InvalidReference(
            "missing checkpoint Original dependency".into(),
        ));
    }
    let retired_partition = classify_retired_partition(base_frontier, membership_rows);
    let checkpoint_id = checkpoint.candidate.checkpoint_id;
    Ok((
        Some(checkpoint_id.clone()),
        CompactionRetirement::Compacted {
            checkpoint_id,
            base_frontier,
            checkpoint_original_ids,
            retired_entry_ends,
            checkpoint_original_ordinals,
            retired_partition,
        },
    ))
}

pub(super) fn capture_history_scope(
    store: &SqliteConversationStore,
) -> Result<ConversationHistoryScope, ConversationStoreError> {
    store.read_transaction(|tx| {
        let is_fork = super::forks::is_fork(tx)?;
        let mut segments = if is_fork {
            ancestor_segments(tx)?
        } else {
            Vec::new()
        };
        let local_frontier = physical_frontier(tx)?;
        segments.push(LineageSegment {
            conversation_id: store.conversation_id.clone(),
            entry_through: local_frontier,
            is_local: true,
        });
        let (readable_end_entry, readable_end_ordinal) = readable_bounds(tx, &segments)?;
        let (checkpoint_id, retirement) = match effective_head_checkpoint(tx, is_fork)? {
            None => (None, CompactionRetirement::NoCompaction),
            Some(checkpoint) => {
                capture_compaction_retirement(tx, &segments, readable_end_ordinal, checkpoint)?
            }
        };
        Ok(ConversationHistoryScope {
            conversation_id: store.conversation_id.clone(),
            checkpoint_id,
            readable_end_entry,
            readable_end_ordinal,
            segments,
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
    let unique_ids: BTreeSet<&str> = message_ids.iter().map(MessageId::as_str).collect();
    let around = u64::try_from(around).unwrap_or(u64::MAX);
    store.read_transaction(|tx| {
        let (cte, base_params) = segments_cte(&active)?;
        let id_idx = base_params.len() + 1;
        let end_idx = base_params.len() + 2;
        let sql = format!(
            "{cte}
            SELECT m.message_ordinal
            FROM seg
            CROSS JOIN main.entries m INDEXED BY entries_message_id
              ON m.conversation_id = seg.conv_id
             AND m.message_id = ?{id_idx}
            WHERE m.id <= seg.entry_through
              AND m.message_ordinal IS NOT NULL
              AND m.message_ordinal <= ?{end_idx}"
        );
        let end_value = Value::Integer(seq_to_i64(scope.readable_end_ordinal)?);
        let mut ranges = Vec::new();
        let mut lookup = tx.prepare(&sql).map_err(|error| {
            sqlite_error(&error, format!("prepare history item lookup: {error}"))
        })?;
        for id in unique_ids {
            let mut params = base_params.clone();
            params.push(Value::Text(id.to_owned()));
            params.push(end_value.clone());
            let mut rows = lookup.query(params_from_iter(params)).map_err(|error| {
                sqlite_error(&error, format!("query history item lookup: {error}"))
            })?;
            while let Some(row) = rows.next().map_err(|error| {
                sqlite_error(&error, format!("read history item ordinal: {error}"))
            })? {
                let ordinal = nonnegative(
                    row.get::<_, i64>(0).map_err(|error| {
                        sqlite_error(&error, format!("decode history item ordinal: {error}"))
                    })?,
                    "history item ordinal",
                )?;
                let lo = ordinal.saturating_sub(around).max(1);
                let hi = ordinal
                    .saturating_add(around)
                    .min(scope.readable_end_ordinal);
                if lo <= hi {
                    ranges.push((lo, hi));
                }
            }
        }
        let mut records = Vec::new();
        for (lo, hi) in merge_ranges(ranges) {
            records.extend(query_records_in_range(
                tx, scope, &active, lo, hi, "ASC", None,
            )?);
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
    let fetch_limit = i64::try_from(limit)
        .ok()
        .and_then(|value| value.checked_add(1))
        .ok_or_else(|| storage("history range limit is not representable"))?;
    store.read_transaction(|tx| {
        let mut records =
            query_records_in_range(tx, scope, &active, lo, hi, "ASC", Some(fetch_limit))?;
        let has_more = records.len() > limit;
        if has_more {
            records.truncate(limit);
        }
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

fn non_contiguous_tail(
    tx: &Connection,
    scope: &ConversationHistoryScope,
    active: &[&LineageSegment],
    base_frontier: u64,
    active_through_base: &BTreeSet<u64>,
    count: usize,
) -> Result<Vec<CanonicalHistoryRecord>, ConversationStoreError> {
    let hi = base_frontier.min(scope.readable_end_ordinal);
    if hi == 0 {
        return Ok(Vec::new());
    }
    let (cte, mut params) = segments_cte(active)?;
    let hi_idx = params.len() + 1;
    params.push(Value::Integer(seq_to_i64(hi)?));
    let sql = format!(
        "{cte}
        SELECT m.message_ordinal
        FROM seg
        CROSS JOIN main.entries m INDEXED BY entries_message_ordinal
          ON m.conversation_id = seg.conv_id
         AND m.message_ordinal IS NOT NULL
         AND m.message_ordinal >= 1
         AND m.message_ordinal <= ?{hi_idx}
        WHERE m.id <= seg.entry_through
        ORDER BY m.message_ordinal DESC"
    );
    let mut statement = tx.prepare(&sql).map_err(|error| {
        sqlite_error(&error, format!("prepare non-contiguous tail scan: {error}"))
    })?;
    let mut rows = statement.query(params_from_iter(params)).map_err(|error| {
        sqlite_error(&error, format!("query non-contiguous tail scan: {error}"))
    })?;
    let mut selected = Vec::new();
    while selected.len() < count {
        let Some(row) = rows.next().map_err(|error| {
            sqlite_error(&error, format!("read non-contiguous tail ordinal: {error}"))
        })?
        else {
            break;
        };
        let ordinal = nonnegative(
            row.get::<_, i64>(0).map_err(|error| {
                sqlite_error(
                    &error,
                    format!("decode non-contiguous tail ordinal: {error}"),
                )
            })?,
            "history tail ordinal",
        )?;
        if !active_through_base.contains(&ordinal) {
            selected.push(ordinal);
        }
    }
    selected.reverse();
    load_records_by_ordinals(tx, scope, active, &selected)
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
    let unique_ids: Vec<&str> = message_ids
        .iter()
        .map(MessageId::as_str)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    store.read_transaction(|tx| {
        let end_value = Value::Integer(seq_to_i64(scope.readable_end_ordinal)?);
        let mut resolved = BTreeMap::new();
        for chunk in unique_ids.chunks(IN_BATCH_SIZE) {
            let (cte, mut params) = segments_cte(&active)?;
            let mut placeholders = String::new();
            for (index, id) in chunk.iter().enumerate() {
                if index > 0 {
                    placeholders.push_str(", ");
                }
                let idx = params.len() + 1;
                params.push(Value::Text((*id).to_owned()));
                let _ = write!(placeholders, "?{idx}");
            }
            let end_idx = params.len() + 1;
            params.push(end_value.clone());
            let sql = format!(
                "{cte}
                SELECT m.message_id, m.message_ordinal
                FROM seg
                CROSS JOIN main.entries m INDEXED BY entries_message_id
                  ON m.conversation_id = seg.conv_id
                 AND m.message_id IN ({placeholders})
                WHERE m.id <= seg.entry_through
                  AND m.message_ordinal IS NOT NULL
                  AND m.message_ordinal <= ?{end_idx}"
            );
            let mut statement = tx.prepare(&sql).map_err(|error| {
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
                    resolved.insert(MessageId::new(msg_id), ordinal);
                }
            }
        }
        Ok(resolved)
    })
}

pub(super) fn read_history_tail(
    store: &SqliteConversationStore,
    scope: &ConversationHistoryScope,
    count: usize,
) -> Result<CanonicalHistoryTailPage, ConversationStoreError> {
    validate_scope_owner(store, scope)?;
    let retired_partition = match &scope.retirement {
        CompactionRetirement::NoCompaction => {
            return Ok(CanonicalHistoryTailPage {
                status: RetiredTailStatus::NoCompaction,
                records: Vec::new(),
            });
        }
        CompactionRetirement::Compacted {
            retired_partition: RetiredPartition::Empty,
            ..
        } => {
            return Ok(CanonicalHistoryTailPage {
                status: RetiredTailStatus::EmptyRetiredSet,
                records: Vec::new(),
            });
        }
        CompactionRetirement::Compacted {
            retired_partition, ..
        } => retired_partition,
    };
    if !scope.has_retired_messages() {
        return Ok(CanonicalHistoryTailPage {
            status: RetiredTailStatus::EmptyRetiredSet,
            records: Vec::new(),
        });
    }
    let active = active_segments(&scope.segments);
    if count == 0 || active.is_empty() {
        return Ok(CanonicalHistoryTailPage {
            status: RetiredTailStatus::Available,
            records: Vec::new(),
        });
    }
    store.read_transaction(|tx| {
        let records = match retired_partition {
            RetiredPartition::Empty => Vec::new(),
            RetiredPartition::ContinuousPrefix {
                retired_before_ordinal,
            } => {
                let hi = retired_before_ordinal
                    .saturating_sub(1)
                    .min(scope.readable_end_ordinal);
                if hi == 0 {
                    return Ok(CanonicalHistoryTailPage {
                        status: RetiredTailStatus::EmptyRetiredSet,
                        records: Vec::new(),
                    });
                }
                let limit = i64::try_from(count)
                    .map_err(|_| storage("history tail limit is not representable"))?;
                let mut descending =
                    query_records_in_range(tx, scope, &active, 1, hi, "DESC", Some(limit))?;
                descending.reverse();
                descending
            }
            RetiredPartition::NonContiguous {
                base_frontier,
                active_through_base,
            } => non_contiguous_tail(
                tx,
                scope,
                &active,
                *base_frontier,
                active_through_base,
                count,
            )?,
        };
        Ok(CanonicalHistoryTailPage {
            status: RetiredTailStatus::Available,
            records,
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
        .prepare(&sql)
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
    ) -> Result<Self, ConversationStoreError> {
        count_conversation_store_open();
        let connection = super::schema::open_readonly_wal_connection(path)?;
        let row = super::schema::conversation_row(&connection, &conversation_id, true)?;
        super::schema::from_bound_connection(conversation_id, connection, row)
    }

    /// Reads physical lineage metadata for every conversation row (including retired ancestors)
    /// using a short-lived read-only SQLite connection.
    pub fn physical_conversation_lineages(
        path: &Path,
    ) -> Result<Vec<PhysicalConversationLineage>, ConversationStoreError> {
        count_conversation_store_open();
        let connection = super::schema::open_readonly_wal_connection(path)?;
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

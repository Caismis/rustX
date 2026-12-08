//! Immutable request relationships, separate from own lifecycle facts.
use super::{
    Connection, ConversationStoreError, ObservationReadCut, OptionalExtension, TraceFactData,
    TraceFieldKind, TraceFieldSource, TraceRequestContextPage, TraceRequestPredecessorHeader,
    header, params, storage, summary,
};
use crate::observation::trace::TraceContextPresentation;
use crate::sqlite::statements::FixedStatements;

pub fn predecessor(
    connection: &Connection,
    start: u64,
    through: u64,
) -> Result<Option<TraceRequestPredecessorHeader>, ConversationStoreError> {
    super::super::observation_request::validate_start(connection, start, through)?;
    previous_primary(connection, start - 1, through)
}

pub(in crate::sqlite) fn previous_primary(
    connection: &Connection,
    upper: u64,
    through: u64,
) -> Result<Option<TraceRequestPredecessorHeader>, ConversationStoreError> {
    let previous: Option<u64> = connection.query_row_cached("SELECT wire_sequence FROM entries INDEXED BY entries_journal_primary_request_kind_idx WHERE conversation_id=rustx_conversation_row() AND event_kind='model_request_started' AND event_owner_kind='agent' AND wire_sequence<=?1 ORDER BY wire_sequence DESC LIMIT 1",[upper.min(through)],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    previous
        .map(|previous| {
            let own = header(connection, previous, through)?;
            let TraceFactData::RequestStart { request_id, .. } = own.fact else {
                return Err(storage("original predecessor is not a request"));
            };
            let source = own.fields.into_iter().find(|source| {
                matches!(
                    source,
                    TraceFieldSource::Value {
                        field: TraceFieldKind::RequestId,
                        ..
                    }
                )
            });
            Ok(TraceRequestPredecessorHeader {
                start_sequence: previous,
                request_id,
                source,
                summary: summary(connection, previous, through)?,
            })
        })
        .transpose()
}
pub fn retry_failure(
    connection: &Connection,
    start: u64,
    through: u64,
) -> Result<Option<rustx_types::model::error::ModelErrorKind>, ConversationStoreError> {
    super::super::observation_request::validate_start(connection, start, through)?;
    let identity: String = connection
        .query_row_cached(
            "SELECT event_json->'$.event.owner.identity' FROM conversation_entries WHERE wire_sequence=?1",
            [start],
            |row| row.get(0),
        )
        .map_err(|error| storage(error.to_string()))?;
    let mut identity: crate::model::snapshot::RequestIdentity =
        crate::sqlite::decode(&identity, "request identity")?;
    let Some(retry) = identity.retry_number.checked_sub(1) else {
        return Ok(None);
    };
    identity.retry_number = retry;
    let Some(previous) =
        crate::sqlite::request::document::wire_sequence(connection, &identity.request_id())?
            .filter(|previous| *previous < start)
    else {
        return Ok(None);
    };
    let terminal: Option<u64> = connection.query_row_cached(
        "SELECT wire_sequence FROM entries INDEXED BY entries_journal_request_id_kind_idx
         WHERE conversation_id=rustx_conversation_row() AND event_request_id=?1 AND event_kind='model_request_failed' AND wire_sequence>?2 AND wire_sequence<?3 AND wire_sequence<=?4
         ORDER BY wire_sequence DESC LIMIT 1",
        params![identity.request_id().as_str(), previous, start, through], |row| row.get(0),
    ).optional().map_err(|error| super::super::sqlite_error(&error, error.to_string()))?;
    terminal.map_or(Ok(None), |sequence| {
        header(connection, sequence, through).map(|value| match value.fact {
            TraceFactData::Terminal(end) => end.failure_kind,
            _ => None,
        })
    })
}
pub fn context(
    connection: &Connection,
    cut: &ObservationReadCut,
    start: u64,
    offset: u64,
    limit: usize,
) -> Result<TraceRequestContextPage, ConversationStoreError> {
    super::super::observation_request::validate_start(connection, start, cut.read.journal)?;
    if offset > 9_007_199_254_740_991 || limit == 0 || limit > 16 {
        return Err(ConversationStoreError::InvalidReference(
            "invalid bounded Context page".into(),
        ));
    }
    let total: Option<u64> = connection
        .query_row(
            "SELECT json_array_length(content,'$.snapshot.request_context_ids') FROM request_documents WHERE kind='request' AND wire_sequence=?1",
            [start],
            |row| row.get(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, "original request snapshot absent"))?;
    let total = total.ok_or_else(|| storage("native request Context evidence unavailable"))?;
    if offset >= total {
        return Ok(TraceRequestContextPage {
            total,
            items: Vec::new(),
            next_offset: None,
            domain: format!("trace.records.{start}.context"),
        });
    }
    let mut statement = connection.prepare_cached(
        "SELECT ids.key, c.message_ordinal, metadata.value->'$.producer',
                EXISTS(SELECT 1 FROM conversation_entries WHERE event_message_id=ids.value AND event_kind='context_contribution_emitted' AND event_request_id=r.key AND wire_sequence<=?4)
         FROM request_documents r
         JOIN json_each(r.content, '$.snapshot.request_context_ids') ids
         LEFT JOIN conversation_entries c ON c.message_id = ids.value
         LEFT JOIN json_each(r.content, '$.snapshot.contributions') metadata
           ON metadata.value->>'$.message_id' = ids.value
         WHERE r.kind = 'request' AND r.wire_sequence = ?1 AND ids.key >= ?2 AND ids.key < ?3
         ORDER BY ids.key",
    ).map_err(|error| storage(error.to_string()))?;
    let end = offset.saturating_add(limit as u64).min(total);
    let rows = statement
        .query_map(params![start, offset, end, cut.read.journal], |row| {
            Ok((
                row.get::<_, u64>(0)?,
                row.get::<_, Option<u64>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, bool>(3)?,
            ))
        })
        .map_err(|error| storage(error.to_string()))?;
    let mut items = Vec::with_capacity(limit);
    for row in rows {
        let (ordinal, position, producer, emitted) =
            row.map_err(|error| storage(error.to_string()))?;
        if ordinal != offset + items.len() as u64 {
            return Err(storage("native request Context row missing"));
        }
        let position = position.ok_or_else(|| storage("original context message unavailable"))?;
        let canonical = super::canonical(connection, cut, position)?;
        let producer = crate::sqlite::decode(
            &producer.ok_or_else(|| storage("original accepted context owner absent"))?,
            "Context producer",
        )?;
        let value = TraceContextPresentation::from_canonical(canonical, producer, emitted)?;
        let rustx_types::observation::content::CanonicalContentLocator::ByLedgerPosition {
            position,
        } = value.locator
        else {
            return Err(storage("native Context has no numeric C"));
        };
        if position > cut.ledger_through {
            return Err(storage("native Context C exceeds captured cut"));
        }
        items.push(value);
    }
    let next = offset + items.len() as u64;
    if next < total && items.len() < limit {
        return Err(storage("native request Context row missing"));
    }
    Ok(TraceRequestContextPage {
        total,
        items,
        next_offset: (next < total).then_some(next),
        domain: format!("trace.records.{start}.context"),
    })
}

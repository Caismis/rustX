//! Optional original-request and adoption relationships; never execution authority.
use super::{
    Connection, ConversationStoreError, ObservationReadCut, OptionalExtension, TraceFactData,
    TraceFieldKind, TraceFieldSource, header, params, storage,
};
use crate::observation::TraceAdoptionPage;
use crate::sqlite::statements::FixedStatements;
use rustx_types::events::types::ToolObservationOccurrence;

pub fn tool_definition(
    connection: &Connection,
    cut: &ObservationReadCut,
    occurrence: &ToolObservationOccurrence,
) -> Result<Option<TraceFieldSource>, ConversationStoreError> {
    if occurrence.ledger_position == 0 || occurrence.ledger_position > cut.ledger_through {
        return Err(ConversationStoreError::InvalidReference(
            "Tool definition beyond original C cut".into(),
        ));
    }
    let (ordinal, tool_id, committed, start): (u64, String, Option<u64>, Option<u64>) = connection.query_row_cached(
        "SELECT c.observation_tool_ordinal,c.tool_id,c.commit_sequence,m.observation_accepted_request
         FROM canonical_tool_calls c JOIN message_ledger m ON m.position=c.assistant_ledger_position
         WHERE c.observation_ledger=?1 AND c.block_index=?2",
        params![occurrence.ledger_position, occurrence.block_index.get()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    ).optional().map_err(|error| storage(error.to_string()))?.ok_or_else(|| {
        ConversationStoreError::InvalidReference("original Tool definition occurrence absent".into())
    })?;
    if ordinal != occurrence.tool_ordinal {
        return Err(ConversationStoreError::InvalidReference(
            "Tool definition occurrence differs from original C".into(),
        ));
    }
    let committed = committed
        .filter(|sequence| *sequence <= cut.read.journal)
        .ok_or_else(|| {
            storage("original Tool definition request relationship unavailable at cut")
        })?;
    if !matches!(header(connection, committed, cut.read.journal)?.fact,
        TraceFactData::AssistantCommit { ledger_position } if ledger_position == occurrence.ledger_position)
    {
        return Err(storage("Tool definition accepted C relationship differs"));
    }
    let start = start
        .filter(|start| *start < committed)
        .ok_or_else(|| storage("original Tool definition request relationship unavailable"))?;
    super::super::observation_request::validate_start(connection, start, cut.read.journal)?;
    definition_at(connection, start, &tool_id)
}

pub(in crate::sqlite) fn definition_at(
    connection: &Connection,
    start: u64,
    tool_id: &str,
) -> Result<Option<TraceFieldSource>, ConversationStoreError> {
    let catalog = crate::sqlite::request::configuration::catalog_at(connection, start)
        .map_err(|error| storage(error.to_string()))?;
    let Some(definition) = catalog
        .iter()
        .position(|definition| definition.id.as_str() == tool_id)
    else {
        return Ok(None);
    };
    let tool = &catalog[definition];
    let value = crate::observation::trace::TraceToolDefinition {
        tool_id: tool.id.clone(),
        name: tool.name.clone(),
        description: crate::observation::trace::TraceText {
            text: tool.description.clone(),
            truncated: false,
        },
        input_schema: crate::observation::trace::TraceJson {
            value: tool.input_schema.as_ref().clone(),
            truncated: false,
        },
    };
    let source = crate::read_layout::SeekableObservationSource::new(&value).map_err(storage)?;
    Ok(Some(TraceFieldSource::Value {
        field: TraceFieldKind::Definition,
        domain: format!("trace.records.{start}.detail.request.tools"),
        item_offset: definition as u64,
        path: Vec::new(),
        encoded_bytes: source.byte_length(),
    }))
}

pub fn adoption_page(
    connection: &Connection,
    cut: &ObservationReadCut,
    sequence: u64,
    offset: u64,
    limit: usize,
) -> Result<TraceAdoptionPage, ConversationStoreError> {
    if offset > 9_007_199_254_740_991 || limit == 0 || limit > 32 {
        return Err(ConversationStoreError::InvalidReference(
            "invalid bounded adoption page".into(),
        ));
    }
    let TraceFactData::Adoption {
        total,
        first_ledger_positions,
        ..
    } = header(connection, sequence, cut.read.journal)?.fact
    else {
        return Err(ConversationStoreError::InvalidReference(
            "Trace source is not an original adoption".into(),
        ));
    };
    // One adoption appends contiguous Ledger positions in the same order as
    // its member ordinals. The header bounds ordinary paging without scanning
    // the batch. A cut through the batch must prove its first omitted member.
    let visible = first_ledger_positions.first().map_or(total, |first| {
        cut.ledger_through
            .saturating_add(1)
            .saturating_sub(*first)
            .min(total)
    });
    if visible < total {
        let verified: bool = connection.query_row_cached(
            "SELECT EXISTS(SELECT 1 FROM trace_adoption_members m JOIN message_ledger c ON c.position=m.ledger_position WHERE m.source_sequence=?1 AND m.ordinal=?2 AND m.ledger_position>?3 AND typeof(m.identity_digest)='blob' AND length(m.identity_digest)=32 AND typeof(c.observation_identity_digest)='blob' AND length(c.observation_identity_digest)=32 AND m.identity_digest=c.observation_identity_digest)",
            params![sequence, visible, cut.ledger_through],
            |row| row.get(0),
        ).map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        if !verified {
            return Err(storage("original adoption boundary evidence differs"));
        }
    }
    let total = visible;
    if offset > total {
        return Err(ConversationStoreError::InvalidReference(
            "adoption offset exceeds original total".into(),
        ));
    }
    let mut statement=connection.prepare_cached(
        "SELECT m.ordinal,m.ledger_position,CASE WHEN typeof(m.identity_digest)='blob' AND length(m.identity_digest)=32 AND typeof(c.observation_identity_digest)='blob' AND length(c.observation_identity_digest)=32 AND m.identity_digest=c.observation_identity_digest THEN 1 ELSE 0 END FROM trace_adoption_members m JOIN message_ledger c ON c.position=m.ledger_position WHERE m.source_sequence=?1 AND m.ordinal>=?2 AND m.ordinal<?3 ORDER BY m.ordinal LIMIT ?4",
    ).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let rows = statement
        .query_map(params![sequence, offset, total, limit], |row| {
            Ok((
                row.get::<_, u64>(0)?,
                row.get::<_, u64>(1)?,
                row.get::<_, bool>(2)?,
            ))
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut items = Vec::with_capacity(limit);
    for row in rows {
        let (ordinal, position, identity) = row.map_err(|error| storage(error.to_string()))?;
        if ordinal != offset + items.len() as u64
            || !identity
            || position > cut.ledger_through
            || usize::try_from(ordinal)
                .ok()
                .and_then(|index| first_ledger_positions.get(index))
                .is_some_and(|original| *original != position)
        {
            return Err(storage("original adoption member evidence differs"));
        }
        items.push(super::canonical(connection, cut, position)?);
    }
    let next = offset + items.len() as u64;
    if next < total && items.len() < limit {
        return Err(storage("original adoption member evidence missing"));
    }
    Ok(TraceAdoptionPage {
        total,
        items,
        next_offset: (next < total).then_some(next),
    })
}

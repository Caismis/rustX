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
    let owner = super::super::canonical::tools::assistant(connection, occurrence.ledger_position)?;
    let (ordinal, call) = super::super::canonical::tools::call_at(&owner, occurrence.block_index)?;
    let committed = super::super::canonical::tools::assistant_commit(connection, &owner.id)?
        .map(|event| event.sequence);
    let start: Option<u64> = connection
        .query_row_cached(
            "SELECT r.wire_sequence FROM conversation_entries m LEFT JOIN request_documents r ON r.scope=m.conversation_id AND r.kind='request' AND r.key=m.producing_request_id WHERE m.message_ordinal=?1",
            [occurrence.ledger_position],
            |row| row.get(0),
        )
        .map_err(|error| storage(error.to_string()))?;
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
    definition_at(connection, start, call.tool_id.as_str())
}

pub(in crate::sqlite) fn definition_at(
    connection: &Connection,
    start: u64,
    tool_id: &str,
) -> Result<Option<TraceFieldSource>, ConversationStoreError> {
    let catalog = crate::sqlite::request::configuration::catalog_at(connection, start)
        .map_err(|error| storage(error.to_string()))?;
    let Some((definition, tool)) = catalog
        .iter()
        .enumerate()
        .find(|(_, definition)| definition.id.as_str() == tool_id)
    else {
        return Ok(None);
    };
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
    if sequence == 0 || sequence > cut.read.journal {
        return Err(ConversationStoreError::InvalidReference(
            "Trace adoption beyond original J cut".into(),
        ));
    }
    let (total, first): (u64, Option<u64>) = connection
        .query_row_cached(
            "SELECT json_array_length(e.event_json,'$.event.message_ids'), l.message_ordinal
             FROM conversation_entries e LEFT JOIN conversation_entries l
               ON l.message_id=json_extract(e.event_json,'$.event.message_ids[0]')
             WHERE e.wire_sequence=?1 AND e.event_kind='inbound_turn_adopted'",
            [sequence],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| storage(error.to_string()))?
        .ok_or_else(|| {
            ConversationStoreError::InvalidReference(
                "Trace source is not an original adoption".into(),
            )
        })?;
    let first = if total == 0 {
        0
    } else {
        first.ok_or_else(|| storage("original adoption member evidence differs"))?
    };
    let visible = cut
        .ledger_through
        .saturating_add(1)
        .saturating_sub(first)
        .min(total);
    if offset > visible {
        return Err(ConversationStoreError::InvalidReference(
            "adoption offset exceeds original total".into(),
        ));
    }
    let mut member = connection
        .prepare_cached(
            "SELECT l.message_id = json_extract(e.event_json,'$.event.message_ids[' || ?2 || ']')
         FROM conversation_entries e JOIN conversation_entries l ON l.message_ordinal = ?3 WHERE e.wire_sequence = ?1",
        )
        .map_err(|error| storage(error.to_string()))?;
    let mut verify = |ordinal| {
        let position = first + ordinal;
        let matches = member
            .query_row(params![sequence, ordinal, position], |row| {
                row.get::<_, Option<bool>>(0)
            })
            .optional()
            .map_err(|error| storage(error.to_string()))?
            .flatten();
        if matches != Some(true) {
            return Err(storage("original adoption member evidence differs"));
        }
        Ok(position)
    };
    if visible < total {
        verify(visible)?;
    }
    let total = visible;
    let next = offset.saturating_add(limit as u64).min(total);
    let mut items = Vec::with_capacity(limit);
    for ordinal in offset..next {
        items.push(super::canonical(connection, cut, verify(ordinal)?)?);
    }
    Ok(TraceAdoptionPage {
        total,
        items,
        next_offset: (next < total).then_some(next),
    })
}

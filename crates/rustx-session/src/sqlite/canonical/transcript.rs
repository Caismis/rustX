//! Bounded reads of the derived transcript ordering spine and Surface boundaries.

pub(in crate::sqlite) mod window;

use crate::sqlite::canonical::ledger::validate_surface_revision;
use crate::sqlite::{decode, nonnegative, provenance, seq_to_i64, storage};
use crate::working_set::SurfaceRevision;
use rusqlite::Connection;
use rusqlite::OptionalExtension;
use rustx_events::types::RuntimeEvent;
use rustx_transcript::message::types::{InboundKind, MessageBlock};
use {
    crate::{
        StoreError, SurfaceUserMessageBoundary, SurfaceUserMessageBoundaryPage,
        TRANSCRIPT_PAGE_LIMIT_MAX, TranscriptEntry, TranscriptItem, TranscriptPage,
    },
    rustx_transcript::durable::canonical::TranscriptCursor,
};

pub fn load_canonical_rows(connection: &Connection) -> Result<Vec<MessageBlock>, StoreError> {
    load_canonical_through(connection, i64::MAX)
}

pub(in crate::sqlite) fn load_canonical_through(
    connection: &Connection,
    through: i64,
) -> Result<Vec<MessageBlock>, StoreError> {
    let mut messages = Vec::new();
    visit_canonical(connection, through, |_, message| messages.push(message))?;
    Ok(messages)
}

fn visit_canonical(
    connection: &Connection,
    through: i64,
    mut visit: impl FnMut(usize, MessageBlock),
) -> Result<usize, StoreError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT message_id,resolved_message_json,
                CASE WHEN wire_conversation_id=rustx_conversation()
                     THEN message_ordinal END
             FROM canonical_messages WHERE message_ordinal<=?1 ORDER BY message_ordinal",
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, format!("load Ledger: {error}")))?;
    let mut rows = statement.query([through]).map_err(|error| {
        crate::sqlite::sqlite_error(&error, format!("load Ledger query: {error}"))
    })?;
    let mut count = 0;
    while let Some(row) = rows
        .next()
        .map_err(|error| storage(format!("load Ledger row: {error}")))?
    {
        let (ordinal, message) = canonical_message(row)?;
        if ordinal != count + 1 {
            return Err(StoreError::InvalidReference(
                "non-contiguous canonical position".into(),
            ));
        }
        count = ordinal;
        visit(ordinal, message);
    }
    if through != i64::MAX && i64::try_from(count) != Ok(through) {
        return Err(StoreError::InvalidReference(
            "missing canonical prefix".into(),
        ));
    }
    Ok(count)
}

pub(super) fn canonical_message(
    row: &rusqlite::Row<'_>,
) -> Result<(usize, MessageBlock), StoreError> {
    let invalid = |detail| StoreError::InvalidReference(format!("invalid canonical row: {detail}"));
    let ordinal: usize = row.get(2).map_err(|err| invalid(err.to_string()))?;
    let text = |column: usize| {
        row.get_ref(column)
            .map_err(|err| invalid(err.to_string()))?
            .as_str()
            .map_err(|err| invalid(err.to_string()))
    };
    let id = text(0)?;
    let message: MessageBlock = decode(text(1)?, "Ledger message")?;
    if message.id().as_str() != id {
        return Err(invalid(format!(
            "Ledger row {id} contains message {}",
            message.id()
        )));
    }
    Ok((ordinal, message))
}

pub fn load_transcript_tools(
    connection: &Connection,
    assistant: &rustx_transcript::message::types::AssistantMessageBlock,
) -> Result<Vec<crate::TranscriptTool>, StoreError> {
    let mut tools = Vec::new();
    for (index, call) in super::tools::calls(assistant) {
        let block_index = rustx_transcript::message::types::ContentBlockIndex::new(
            u32::try_from(index).map_err(|_| storage("Tool block index overflow"))?,
        );
        let result = super::tools::result_position(connection, &assistant.id, block_index)?
            .map(|position| {
                let message =
                    crate::sqlite::observation::canonical_blocks::load(connection, position)?;
                match message {
                    MessageBlock::Tool(tool)
                        if tool.occurrence.assistant_message_id == assistant.id
                            && tool.occurrence.block_index == block_index
                            && tool.tool_call_id == call.id
                            && tool.tool_id == call.tool_id =>
                    {
                        Ok(std::sync::Arc::unwrap_or_clone(tool.result))
                    }
                    _ => Err(storage(
                        "canonical Tool occurrence references a foreign result",
                    )),
                }
            })
            .transpose()?;
        tools.push(crate::TranscriptTool {
            message_id: assistant.id.clone(),
            block_index,
            call: call.clone(),
            result,
        });
    }
    Ok(tools)
}

/// Reads the bounded transcript ordering spine newest-first, resolves each
/// reference through its canonical durable owner, and returns the selected
/// rows in chronological order.
pub fn load_transcript_page(
    connection: &Connection,
    before: Option<TranscriptCursor>,
    limit: usize,
) -> Result<TranscriptPage, StoreError> {
    if limit == 0 {
        return Ok(TranscriptPage {
            inherited_through: inherited_transcript_through(connection)?,
            entries: Vec::new(),
            next_cursor: None,
        });
    }
    if limit > TRANSCRIPT_PAGE_LIMIT_MAX {
        return Err(storage(format!(
            "transcript page limit {limit} exceeds maximum {TRANSCRIPT_PAGE_LIMIT_MAX}"
        )));
    }
    let before = before
        .map(|cursor| seq_to_i64(cursor.get()))
        .transpose()?
        .unwrap_or(i64::MAX);
    let forked = super::super::forks::is_fork(connection)?;
    let mut references = window::rows(
        connection,
        "t.position,t.native_reference_kind,t.native_reference_id",
        1..=before - 1,
        limit + 1,
        true,
        forked,
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        },
    )?;

    let has_more = references.len() > limit;
    references.truncate(limit);
    let next_cursor = has_more
        .then(|| references.last().map(|(position, _, _)| *position))
        .flatten()
        .map(|position| {
            TranscriptCursor::new(
                u64::try_from(position).expect("transcript positions are non-negative"),
            )
        });
    references.reverse();
    let entries = references
        .into_iter()
        .map(|(position, reference_kind, reference_id)| {
            let cursor = TranscriptCursor::new(
                u64::try_from(position).map_err(|_| storage("negative transcript position"))?,
            );
            let item = load_transcript_item(connection, &reference_kind, &reference_id)?;
            let mut tool_calls = Vec::new();
            if let TranscriptItem::Message {
                message: MessageBlock::Assistant(assistant),
            } = &item
            {
                tool_calls = load_transcript_tools(connection, assistant)?;
            }
            Ok(TranscriptEntry {
                tool_calls,
                cursor,
                item,
            })
        })
        .collect::<Result<Vec<_>, StoreError>>()?;
    Ok(TranscriptPage {
        inherited_through: inherited_position(connection, forked)?,
        entries,
        next_cursor,
    })
}

pub const INHERITED_TRANSCRIPT_THROUGH_SQL: &str = "SELECT COALESCE((SELECT (record->>'$.seed.transcript') FROM conversations WHERE rowid=rustx_conversation_row() AND json_type(record,'$.seed') IS NOT NULL),0)";

/// The seed owns canonical Ledger positions, not remapped message spelling or
/// origin Conversation IDs. Context messages have no transcript row, while
/// terminal-only inherited turns do: both are covered by this native boundary.
/// Bootstrap persists its final transcript watermark atomically with the seed;
/// local appends and repeated bounded reads never recompute the inherited prefix.
pub fn inherited_transcript_through(
    connection: &Connection,
) -> Result<TranscriptCursor, StoreError> {
    inherited_position(connection, super::super::forks::is_fork(connection)?)
}

fn inherited_position(
    connection: &Connection,
    forked: bool,
) -> Result<TranscriptCursor, StoreError> {
    if forked {
        let (position, _) = super::super::forks::transcript_bounds(connection, i64::MAX, i64::MAX)?;
        return nonnegative(position, "inherited transcript boundary").map(TranscriptCursor::new);
    }
    let position: i64 = connection
        .prepare_cached(INHERITED_TRANSCRIPT_THROUGH_SQL)
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("inherited transcript boundary: {error}"))
        })?
        .query_row([], |row| row.get(0))
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("inherited transcript boundary: {error}"))
        })?;
    Ok(TranscriptCursor::new(nonnegative(
        position,
        "inherited transcript boundary",
    )?))
}

/// Resolves one transcript reference without copying its body into the
/// ordering table.
pub fn load_transcript_item(
    connection: &Connection,
    reference_kind: &str,
    reference_id: &str,
) -> Result<TranscriptItem, StoreError> {
    match reference_kind {
        "inherited_turn" => Ok(TranscriptItem::InheritedTurn {
            provenance: provenance::turn_at(
                connection,
                reference_id
                    .parse::<i64>()
                    .map_err(|error| storage(error.to_string()))?,
            )?,
        }),

        "fork_terminal" => Ok(TranscriptItem::InheritedTurn {
            provenance: super::super::forks::terminal(
                connection,
                reference_id
                    .parse::<u64>()
                    .map_err(|error| storage(error.to_string()))?,
            )?,
        }),

        "message" => {
            let ledger_json: Option<String> = connection
                .query_row(
                    "SELECT resolved_message_json FROM canonical_messages WHERE message_id=?1",
                    [reference_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| {
                    crate::sqlite::sqlite_error(
                        &error,
                        format!("transcript Ledger lookup: {error}"),
                    )
                })?;
            let message = if let Some(json) = ledger_json {
                decode::<MessageBlock>(&json, "transcript message")?
            } else {
                return Err(StoreError::InvalidReference(format!(
                    "transcript message reference {reference_id} has no durable owner"
                )));
            };
            if crate::working_set::message_id_of(&message).as_str() != reference_id {
                return Err(StoreError::InvalidReference(format!(
                    "transcript message reference {reference_id} contains a different message"
                )));
            }
            Ok(TranscriptItem::Message { message })
        }
        "interaction_event" | "workflow_delivery" | "configuration_event" | "attempt_terminal" => {
            load_transcript_event(connection, reference_kind, reference_id)
        }
        other => Err(StoreError::InvalidReference(format!(
            "unknown transcript reference kind {other}"
        ))),
    }
}

pub fn load_transcript_event(
    connection: &Connection,
    reference_kind: &str,
    reference_id: &str,
) -> Result<TranscriptItem, StoreError> {
    let event = crate::sqlite::journal::find_event_by_id(
        connection,
        &rustx_identity::EventId::new(reference_id),
    )?
    .ok_or_else(|| {
        StoreError::InvalidReference(format!(
            "transcript event reference {reference_id} has no durable event"
        ))
    })?;
    if event.event_id.as_str() != reference_id {
        return Err(StoreError::InvalidReference(format!(
            "transcript event reference {reference_id} contains a different event"
        )));
    }
    match (reference_kind, &event.event) {
        (
            "attempt_terminal",
            RuntimeEvent::AttemptCancelled { .. }
            | RuntimeEvent::AttemptFailed { .. }
            | RuntimeEvent::AttemptTimedOut { .. }
            | RuntimeEvent::AttemptLimitExceeded { .. },
        ) => Ok(TranscriptItem::AttemptTerminal { event }),
        ("interaction_event", RuntimeEvent::InteractionRequested { .. }) => {
            Ok(TranscriptItem::InteractionRequested { event })
        }
        ("interaction_event", RuntimeEvent::InteractionSettled { .. }) => {
            Ok(TranscriptItem::InteractionSettled { event })
        }
        ("workflow_delivery", RuntimeEvent::WorkflowDeliveryCommitted { .. }) => {
            Ok(TranscriptItem::WorkflowDelivery { event })
        }
        ("configuration_event", RuntimeEvent::ConfigurationApplied { .. }) => {
            Ok(TranscriptItem::ConfigurationApplied { event })
        }
        _ => Err(StoreError::InvalidReference(format!(
            "transcript event reference {reference_id} is not a matching transcript event"
        ))),
    }
}

pub fn load_user_message_boundaries(
    connection: &Connection,
    through: SurfaceRevision,
) -> Result<Vec<SurfaceUserMessageBoundary>, StoreError> {
    Ok(load_user_message_boundaries_page_internal(connection, through, None)?.boundaries)
}

pub fn load_user_message_boundaries_page_internal(
    connection: &Connection,
    through: SurfaceRevision,
    page: Option<(usize, usize)>,
) -> Result<SurfaceUserMessageBoundaryPage, StoreError> {
    if let Some((_, limit)) = page
        && limit == 0
    {
        return Err(storage(
            "historical user-message boundary page limit must be positive",
        ));
    }
    validate_surface_revision(connection, through)?;
    if through == SurfaceRevision::INITIAL {
        return Ok(SurfaceUserMessageBoundaryPage {
            boundaries: Vec::new(),
            next_offset: None,
        });
    }
    let mut boundaries = Vec::new();
    let mut boundary_count = 0_usize;
    let visited = visit_canonical(connection, i64::MAX, |ordinal, message| {
        if ordinal as u64 <= through.get()
            && let MessageBlock::User(user) = message
            && user.kind == InboundKind::Message
        {
            if page
                .is_none_or(|(offset, limit)| boundary_count >= offset && boundaries.len() < limit)
            {
                boundaries.push(SurfaceUserMessageBoundary {
                    surface_revision: SurfaceRevision::new(ordinal as u64),
                    message: user,
                });
            }
            boundary_count += 1;
        }
    })?;
    if (visited as u64) < through.get() {
        return Err(StoreError::InvalidReference(
            "missing canonical prefix".into(),
        ));
    }
    let next_offset = page.and_then(|(offset, _)| {
        let end = offset.saturating_add(boundaries.len());
        (end < boundary_count).then_some(end)
    });
    Ok(SurfaceUserMessageBoundaryPage {
        boundaries,
        next_offset,
    })
}

pub fn load_user_message_boundaries_page(
    connection: &Connection,
    through: SurfaceRevision,
    offset: usize,
    limit: usize,
) -> Result<SurfaceUserMessageBoundaryPage, StoreError> {
    load_user_message_boundaries_page_internal(connection, through, Some((offset, limit)))
}

pub const TRANSCRIPT_ATTEMPTS_SQL: &str = concat!(
    "SELECT CASE WHEN e.attempt_id IS NOT NULL THEN e.attempt_id WHEN e.attempt_num IS NOT NULL THEN coalesce(e.wire_conversation_id,rustx_conversation()) || '-attempt-' || e.attempt_num END ",
    "FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence ",
    "WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=2 AND r.ref_key=?1 AND r.kind_code=",
    journal_key!(assistant_message_committed),
    " AND r.wire_sequence<=?2"
);

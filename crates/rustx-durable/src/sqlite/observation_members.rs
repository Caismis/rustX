//! Finite process facts over the original canonical/Journal membership.
use super::{Connection, ConversationStoreError, OptionalExtension, params, storage};
use crate::sqlite::statements::FixedStatements;
use rustx_types::events::types::{RuntimeEvent, RuntimeEventEnvelope};
pub type Captured = crate::observation::AttemptMemberCounts;

pub fn members(
    connection: &Connection,
    attempt: &rustx_types::runtime::identity::AttemptId,
    through: u64,
) -> Result<Captured, ConversationStoreError> {
    let mut counts = Captured::default();
    let mut statement = connection
        .prepare_cached(&super::reading::attempt_facts::LINEAGE)
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    let row_error = |error: rusqlite::Error| super::sqlite_error(&error, error.to_string());
    let mut rows = statement
        .query(params![attempt.as_str(), through])
        .map_err(row_error)?;
    while let Some(row) = rows.next().map_err(row_error)? {
        let json: String = row.get(0).map_err(row_error)?;
        let sequence: u64 = row.get(1).map_err(row_error)?;
        let event: RuntimeEventEnvelope = super::decode(&json, "attempt membership event")?;
        if event.sequence != sequence || event.attempt_id.as_ref() != Some(attempt) {
            return Err(storage(
                "member ownership differs from native Journal coordinates",
            ));
        }
        counts = apply(connection, &event, counts, None)?;
    }
    Ok(counts)
}

#[must_use]
pub fn requires_members(event: &RuntimeEventEnvelope) -> bool {
    event.attempt_id.is_some()
        && matches!(
            event.event,
            RuntimeEvent::AssistantMessageCommitted { .. }
                | RuntimeEvent::AttemptCompleted { .. }
                | RuntimeEvent::AttemptCancelled { .. }
                | RuntimeEvent::AttemptFailed { .. }
                | RuntimeEvent::AttemptTimedOut { .. }
                | RuntimeEvent::AttemptLimitExceeded { .. }
        )
}
fn process_event(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    previous: Option<crate::observation::MemberProcessHeader>,
) -> Result<crate::observation::MemberProcessHeader, ConversationStoreError> {
    use crate::reading::TurnProcessOutcome as Outcome;
    let attempt = event
        .attempt_id
        .as_ref()
        .ok_or_else(|| storage("member owner absent"))?;
    let mut owner = if let Some(previous) = previous {
        previous
    } else {
        let started: Option<(u64, String)> = connection.query_row_cached(
            concat!("SELECT wire_sequence,event_timestamp FROM entries INDEXED BY entries_journal_attempt_kind_idx WHERE conversation_id=rustx_conversation_row() AND attempt_key = ", crate::sqlite::event_owner_key::attempt_parameter!("?1"), " AND event_kind_key=x'0002' AND wire_sequence<=?2 ORDER BY wire_sequence DESC LIMIT 1"),
            params![attempt.as_str(), event.sequence], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        crate::observation::MemberProcessHeader {
            conversation_id: event.conversation_id.clone(),
            attempt_id: (attempt.as_str().len() <= 512).then(|| attempt.clone()),
            attempt_id_source: if attempt.as_str().len() > 512 {
                Some(super::observation_identity::journal(
                    started
                        .as_ref()
                        .map_or(event.sequence, |(sequence, _)| *sequence),
                    attempt,
                )?)
            } else {
                None
            },
            event_id: None,
            outcome: Outcome::Running,
            cancellation_reason: None,
            started_at: started
                .as_ref()
                .map(|(_, timestamp)| {
                    chrono::DateTime::parse_from_rfc3339(timestamp)
                        .map(|value| value.with_timezone(&chrono::Utc))
                })
                .transpose()
                .map_err(|_| storage("native member clock is corrupt"))?,
            ended_at: None,
            native_start: started.as_ref().map(|(sequence, _)| *sequence),
            native_terminal: None,
            owner_anchor: started
                .as_ref()
                .map_or(event.sequence, |(sequence, _)| *sequence),
        }
    };
    let outcome = match event.event {
        RuntimeEvent::AttemptCompleted { .. } => Some(Outcome::Completed),
        RuntimeEvent::AttemptCancelled { .. } => Some(Outcome::Cancelled),
        RuntimeEvent::AttemptFailed { .. } => Some(Outcome::Failed),
        RuntimeEvent::AttemptTimedOut { .. } => Some(Outcome::TimedOut),
        RuntimeEvent::AttemptLimitExceeded { .. } => Some(Outcome::LimitExceeded),
        _ => None,
    };
    if let Some(outcome) = outcome {
        owner.outcome = outcome;
        if let RuntimeEvent::AttemptCancelled { reason, .. } = event.event {
            owner.cancellation_reason = Some(reason);
        }
        owner.event_id = (event.event_id.as_str().len() <= 256).then(|| event.event_id.clone());
        owner.ended_at = Some(event.timestamp);
        owner.native_terminal = Some(event.sequence);
    }
    Ok(owner)
}
fn member_identity(
    connection: &Connection,
    conversation: &rustx_types::runtime::identity::ConversationId,
    counts: &mut crate::observation::AttemptMemberCounts,
    message: &rustx_types::runtime::identity::MessageId,
    pending: Option<&super::canonical::ledger::PendingMessage<'_>>,
) -> Result<(), ConversationStoreError> {
    use rustx_types::observation::content::{
        CanonicalContentComponent, CanonicalContentLocator, ContentRepresentation, ContentSource,
    };
    let position: u64 = if let Some(pending) = pending {
        pending.ordinal
    } else {
        connection
            .query_row_cached(
                "SELECT message_ordinal FROM ledger_entries WHERE message_id=?1",
                [message.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, "native member canonical identity unavailable")
            })?
    };
    let locator = CanonicalContentLocator::ByLedgerPosition { position };
    let inline = message.as_str().len() <= 256;
    counts.final_message_id = inline.then(|| message.clone());
    counts.final_message_id_deferred = !inline;
    counts.final_message_id_source = if inline {
        None
    } else {
        let source = ContentSource::CanonicalMessageBlock {
            component: CanonicalContentComponent::MessageMetadata,
            locator: locator.clone(),
            block_index: rustx_types::message::types::ContentBlockIndex::new(0),
        };
        Some(if let Some(pending) = pending {
            super::content::pending_message_metadata(conversation, source, pending.message)?
        } else {
            crate::sqlite::content::descriptor(
                connection,
                conversation,
                &source,
                ContentRepresentation::CanonicalJsonV1,
            )?
            .ok_or_else(|| storage("native member identity source unavailable"))?
        })
    };
    counts.final_message_locator = Some(locator);
    Ok(())
}
pub fn prepare_event(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    previous: Option<&Captured>,
    pending: Option<&super::canonical::ledger::PendingMessage<'_>>,
) -> Result<Option<Captured>, ConversationStoreError> {
    if !requires_members(event) {
        return Ok(None);
    }
    let Some(attempt) = &event.attempt_id else {
        return Ok(None);
    };
    let counts = match previous {
        Some(counts) => counts.clone(),
        None => members(connection, attempt, event.sequence.saturating_sub(1))?,
    };
    apply(connection, event, counts, pending).map(Some)
}

fn apply(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    mut counts: Captured,
    pending: Option<&super::canonical::ledger::PendingMessage<'_>>,
) -> Result<Captured, ConversationStoreError> {
    counts.process = Some(process_event(connection, event, counts.process.take())?);
    if let RuntimeEvent::AttemptCompleted { finish_reason, .. } = &event.event {
        counts.completed_response = counts.final_message_locator.is_some()
            && matches!(
                finish_reason,
                rustx_types::model::finish::ModelFinishReason::Stop
                    | rustx_types::model::finish::ModelFinishReason::Refusal
            );
        return Ok(counts);
    }
    let RuntimeEvent::AssistantMessageCommitted {
        message_id,
        aborted,
    } = &event.event
    else {
        return Ok(counts);
    };
    counts.completed_response = false;
    let loaded;
    let message = if let Some(pending) = pending {
        pending.message
    } else {
        loaded = super::canonical::ledger::load_message(connection, message_id)?;
        &loaded
    };
    let super::MessageBlock::Assistant(message) = message else {
        return Err(storage(
            "committed native process message is not an assistant",
        ));
    };
    counts.message_count = counts
        .message_count
        .checked_add(1)
        .ok_or_else(|| storage("native process message count exhausted"))?;
    let tool_calls = message
        .content
        .iter()
        .filter(|block| {
            matches!(
                block,
                rustx_types::message::types::AssistantContentBlock::ToolCall(_)
            )
        })
        .count() as u64;
    counts.tool_call_count = counts
        .tool_call_count
        .checked_add(tool_calls)
        .ok_or_else(|| storage("native process Tool count exhausted"))?;
    let cursor: Option<u64> = if let Some(pending) = pending {
        pending.transcript.map(crate::TranscriptCursor::get)
    } else {
        connection
            .query_row_cached(
                "SELECT position FROM conversation_entries WHERE message_id=?1 AND transcript_kind='message'",
                [message_id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
    };
    if let Some(cursor) = cursor {
        counts.first_cursor = Some(
            counts
                .first_cursor
                .map_or(crate::TranscriptCursor::new(cursor), |previous| {
                    crate::TranscriptCursor::new(previous.get().min(cursor))
                }),
        );
    }
    if !aborted {
        member_identity(
            connection,
            &event.conversation_id,
            &mut counts,
            message_id,
            pending,
        )?;
    }
    Ok(counts)
}
pub fn inherited_members(
    connection: &Connection,
    ordinal: u64,
) -> Result<Captured, ConversationStoreError> {
    let turn = super::provenance::turn_at(connection, super::seq_to_i64(ordinal)?)?;
    let closing: Option<String> = connection.query_row_cached(
        "SELECT provenance_payload->>'$.closing_message_id' FROM document_revisions WHERE kind='response_provenance' AND scope=rustx_conversation_row() AND json_extract(provenance_payload,'$.origin.conversation_id')=?1 AND json_extract(provenance_payload,'$.origin.attempt_id')=?2 LIMIT 1",
        params![turn.id.conversation_id.as_str(), turn.id.attempt_id.as_str()],
        |row| row.get(0),
    ).optional().map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    let source = if turn.id.attempt_id.as_str().len() > 512 {
        Some(super::observation_identity::inherited(
            connection,
            crate::observation::turn::InheritedAttemptIdentityKind::Turn,
            ordinal,
        )?)
    } else {
        None
    };
    inherited_turn_members(connection, &turn, closing.as_deref(), source)
}

pub(super) fn inherited_turn_members(
    connection: &Connection,
    turn: &crate::reading::TurnReadingProvenance,
    closing: Option<&str>,
    attempt_id_source: Option<crate::observation::turn::AttemptIdentitySource>,
) -> Result<Captured, ConversationStoreError> {
    let mut counts = crate::observation::AttemptMemberCounts {
        process: Some(crate::observation::MemberProcessHeader {
            cancellation_reason: None,
            conversation_id: turn.id.conversation_id.clone(),
            attempt_id: attempt_id_source
                .is_none()
                .then(|| turn.id.attempt_id.clone()),
            attempt_id_source,
            event_id: None,
            outcome: turn.outcome.clone().into(),
            started_at: turn.started_at,
            ended_at: turn.ended_at,
            native_start: None,
            native_terminal: None,
            owner_anchor: 0,
        }),
        ..Default::default()
    };
    for id in &turn.process_message_ids {
        let header = super::observation::message(connection, id)?
            .ok_or_else(|| storage("inherited native member header absent"))?;
        counts.message_count = counts
            .message_count
            .checked_add(1)
            .ok_or_else(|| storage("native member count exhausted"))?;
        counts.tool_call_count = counts
            .tool_call_count
            .checked_add(header.tool_call_count)
            .ok_or_else(|| storage("native member Tool count exhausted"))?;
        let cursor: Option<u64> = connection
            .query_row_cached(
                "SELECT position FROM ledger_entries WHERE message_id=?1 AND transcript_kind='message'",
                [id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        if let Some(cursor) = cursor {
            counts.first_cursor = Some(
                counts
                    .first_cursor
                    .map_or(crate::TranscriptCursor::new(cursor), |previous| {
                        crate::TranscriptCursor::new(previous.get().min(cursor))
                    }),
            );
        }
    }
    if let Some(closing) = closing {
        let conversation: String = connection
            .query_row_cached("SELECT rustx_conversation()", [], |row| row.get(0))
            .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
        member_identity(
            connection,
            &rustx_types::runtime::identity::ConversationId::new(conversation),
            &mut counts,
            &rustx_types::runtime::identity::MessageId::new(closing),
            None,
        )?;
        counts.completed_response = true;
    }
    Ok(counts)
}

pub(super) fn attempt_for_message(
    connection: &Connection,
    message: &str,
    through: u64,
) -> Result<Option<String>, ConversationStoreError> {
    connection.query_row_cached(
        "SELECT attempt_id FROM entries INDEXED BY entries_journal_message_id_kind_idx WHERE conversation_id=rustx_conversation_row() AND event_message_id=?1 AND event_kind='assistant_message_committed' AND wire_sequence<=?2 ORDER BY wire_sequence DESC LIMIT 1",
        params![message, through], |row| row.get(0),
    ).optional().map(Option::flatten).map_err(|error| super::sqlite_error(&error, error.to_string()))
}

pub fn latest_for_ledger(
    connection: &Connection,
    position: u64,
    through: u64,
) -> Result<Option<u64>, ConversationStoreError> {
    let message: String = connection
        .query_row_cached(
            "SELECT message_id FROM conversation_entries WHERE message_ordinal=?1",
            [position],
            |row| row.get(0),
        )
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    let Some(attempt) = attempt_for_message(connection, &message, through)? else {
        return Ok(None);
    };
    connection.query_row_cached(
        concat!("SELECT max(wire_sequence) FROM entries INDEXED BY entries_journal_attempt_kind_idx WHERE conversation_id=rustx_conversation_row() AND attempt_key=", crate::sqlite::event_owner_key::attempt_parameter!("?1"), " AND event_kind_key IN (x'0006',x'0008','attempt_cancelled','attempt_failed','attempt_timed_out','attempt_limit_exceeded') AND wire_sequence<=?2"),
        params![attempt, through], |row| row.get(0),
    ).map_err(|error| super::sqlite_error(&error, error.to_string()))
}

pub fn message_members(
    connection: &Connection,
    message_id: &rustx_types::runtime::identity::MessageId,
    through: u64,
) -> Result<Option<Captured>, ConversationStoreError> {
    let ordinal: Option<u64> = connection
        .query_row_cached(
            "SELECT turn_ordinal FROM conversation_entries WHERE message_id=?1 AND turn_ordinal IS NOT NULL",
            [message_id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    if let Some(ordinal) = ordinal {
        return inherited_members(connection, ordinal).map(Some);
    }
    attempt_for_message(connection, message_id.as_str(), through)?
        .map(|attempt| {
            members(
                connection,
                &rustx_types::runtime::identity::AttemptId::new(attempt),
                through,
            )
        })
        .transpose()
}

pub fn at_sequence(
    connection: &Connection,
    sequence: u64,
) -> Result<Captured, ConversationStoreError> {
    let event = super::journal::find_event_at_sequence(connection, sequence)?
        .filter(requires_members)
        .ok_or_else(|| storage("native member event unavailable"))?;
    let attempt = event.attempt_id.as_ref().expect("member event has attempt");
    members(connection, attempt, sequence)
}

fn inherited_terminal_at(
    connection: &Connection,
    cut: &crate::observation::ObservationReadCut,
    transcript: u64,
) -> Result<Option<crate::observation::turn::TurnProcessView>, ConversationStoreError> {
    let reference: Option<Option<String>> = connection.query_row(
        "SELECT CASE WHEN typeof(native_reference_id)='text' AND length(CAST(native_reference_id AS BLOB))<=16 THEN native_reference_id END FROM visible_transcript WHERE position=?1 AND position<=?2 AND native_reference_kind='inherited_turn'",
        params![transcript, cut.inherited_through.get()], |row| row.get(0),
    ).optional().map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let Some(reference) = reference else {
        return Ok(None);
    };
    let reference = reference.ok_or_else(|| storage("inherited terminal ordinal unavailable"))?;
    let ordinal = reference
        .parse::<u64>()
        .ok()
        .filter(|ordinal| {
            ordinal.to_string() == reference
                && ordinal.checked_add(1).is_some_and(|display| {
                    display <= rustx_types::observation::content::CONTENT_SAFE_INTEGER_MAX
                })
        })
        .ok_or_else(|| storage("invalid inherited terminal ordinal"))?;
    inherited_process(
        connection,
        cut,
        ordinal,
        crate::TranscriptCursor::new(transcript),
    )
}

pub fn transcript_process(
    connection: &Connection,
    cut: &crate::observation::ObservationReadCut,
    transcript: u64,
) -> Result<Option<crate::observation::turn::TurnProcessView>, ConversationStoreError> {
    if transcript > cut.read.transcript {
        return Err(ConversationStoreError::InvalidReference(
            "member beyond native transcript cut".into(),
        ));
    }
    if transcript <= cut.inherited_through.get() && super::forks::is_fork(connection)? {
        return super::forks::process(connection, cut, transcript);
    }
    let position: Option<u64> = connection.query_row(
        "SELECT message_ordinal FROM entries WHERE conversation_id=rustx_conversation_row() AND id=?1 AND transcript_kind='message' AND message_ordinal<=?2",
        params![transcript, cut.ledger_through], |row|row.get(0),
    ).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let Some(mut position) = position else {
        if let Some(process) = inherited_terminal_at(connection, cut, transcript)? {
            return Ok(Some(process));
        }
        let sequence:Option<u64>=connection.query_row("SELECT wire_sequence FROM conversation_entries WHERE position=?1 AND transcript_kind='attempt_terminal' AND wire_sequence<=?2 AND observation_kind IN ('attempt_failed','attempt_cancelled','attempt_timed_out','attempt_limit_exceeded')",params![transcript,cut.read.journal],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        return sequence
            .map(|sequence| {
                process_view(
                    connection,
                    cut,
                    at_sequence(connection, sequence)?,
                    Some(crate::TranscriptCursor::new(transcript)),
                )
            })
            .transpose()
            .map(Option::flatten);
    };
    let role: Option<String> = connection.query_row(
        "SELECT json_extract(header_json,'$.role') FROM entries WHERE conversation_id=rustx_conversation_row() AND id=?2 AND message_ordinal=?1 AND header_journal<=?3",
        params![position, transcript, cut.read.journal], |row|row.get(0),
    ).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let role = role.ok_or_else(|| storage("native member message header unavailable"))?;
    if role == "tool" {
        let owner =
            crate::sqlite::canonical::tools::result_assistant_position(connection, position)?;
        let Some(owner) = owner else {
            return Err(storage("native Tool member owner unavailable"));
        };
        position = owner;
    } else if role != "assistant" {
        return Ok(None);
    }
    let inherited: Option<Option<u64>> = connection.query_row(
        "SELECT turn_ordinal FROM entries WHERE conversation_id=rustx_conversation_row() AND message_ordinal=?1 AND membership_digest IS NOT NULL",
        [position], |row|row.get(0),
    ).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    if transcript <= cut.inherited_through.get() && inherited.is_none() {
        return Err(storage("inherited native member relationship absent"));
    }
    if inherited.is_some() {
        super::observation_membership::validate(connection, position)?;
    }
    let counts = if let Some(ordinal) = inherited {
        let Some(ordinal) = ordinal else {
            return Ok(None);
        };
        super::observation_turn::inherited(connection, ordinal)?;
        inherited_members(connection, ordinal)?
    } else {
        let Some(sequence) = latest_for_ledger(connection, position, cut.read.journal)? else {
            return Ok(None);
        };
        at_sequence(connection, sequence)?
    };
    process_view(connection, cut, counts, None)
}
pub fn process_view(
    connection: &Connection,
    cut: &crate::observation::ObservationReadCut,
    counts: crate::observation::AttemptMemberCounts,
    fallback: Option<crate::TranscriptCursor>,
) -> Result<Option<crate::observation::turn::TurnProcessView>, ConversationStoreError> {
    process_view_with_failure(cut, counts, fallback, |terminal| {
        Ok(
            super::observation_execution::summary_at_sequence(connection, terminal)?
                .ok_or_else(|| storage("native member terminal header unavailable"))?
                .failure,
        )
    })
}

/// Only the same event's pre-insert builder may supply these immutable facts.
/// Historical member reads still resolve the terminal from its stored bytes.
pub fn pending_process_view(
    cut: &crate::observation::ObservationReadCut,
    counts: crate::observation::AttemptMemberCounts,
    cursor: crate::TranscriptCursor,
    sequence: u64,
    execution: Option<&super::observation_execution::Captured>,
) -> Result<Option<crate::observation::turn::TurnProcessView>, ConversationStoreError> {
    process_view_with_failure(cut, counts, Some(cursor), |terminal| {
        if terminal != sequence {
            return Err(storage("native member terminal header unavailable"));
        }
        Ok(execution
            .ok_or_else(|| storage("native member terminal header unavailable"))?
            .value
            .failure
            .clone())
    })
}

fn process_view_with_failure(
    cut: &crate::observation::ObservationReadCut,
    counts: crate::observation::AttemptMemberCounts,
    fallback: Option<crate::TranscriptCursor>,
    failure_at: impl FnOnce(
        u64,
    ) -> Result<
        Option<crate::observation::failure::RuntimeClientAttemptFailure>,
        ConversationStoreError,
    >,
) -> Result<Option<crate::observation::turn::TurnProcessView>, ConversationStoreError> {
    use crate::reading::TurnProcessOutcome;
    let owner = counts
        .process
        .ok_or_else(|| storage("native member owner header unavailable"))?;
    if owner.attempt_id.is_none() && owner.attempt_id_source.is_none() {
        return Err(storage("native member owner identity source unavailable"));
    }
    let Some(cursor) = counts.first_cursor.or(fallback) else {
        return Ok(None);
    };
    if cursor.get() > cut.read.transcript {
        return Err(storage("native member seat exceeds cut"));
    }
    let failure = if let (TurnProcessOutcome::Failed, Some(terminal)) =
        (&owner.outcome, owner.native_terminal)
    {
        Some(
            failure_at(terminal)?
                .ok_or_else(|| storage("native member failure header unavailable"))?,
        )
    } else {
        None
    };
    let final_identity = counts.completed_response;
    Ok(Some(crate::observation::turn::TurnProcessView {
        conversation_id: owner.conversation_id,
        attempt_id: owner.attempt_id,
        attempt_id_source: owner.attempt_id_source,
        event_id: owner.event_id,
        control_cursor: cursor.into(),
        final_message_id: final_identity.then_some(counts.final_message_id).flatten(),
        final_message_locator: final_identity
            .then_some(counts.final_message_locator)
            .flatten(),
        final_message_id_deferred: final_identity && counts.final_message_id_deferred,
        final_message_id_source: final_identity
            .then_some(counts.final_message_id_source)
            .flatten(),
        message_count: u32::try_from(
            counts
                .message_count
                .saturating_sub(u64::from(final_identity)),
        )
        .map_err(|_| storage("native member count exceeds protocol"))?,
        tool_call_count: u32::try_from(counts.tool_call_count)
            .map_err(|_| storage("native Tool count exceeds protocol"))?,
        outcome: owner.outcome,
        cancellation_reason: owner.cancellation_reason,
        failure,
        started_at: owner.started_at,
        ended_at: owner.ended_at,
    }))
}

pub fn inherited_process(
    connection: &Connection,
    cut: &crate::observation::ObservationReadCut,
    ordinal: u64,
    fallback: crate::TranscriptCursor,
) -> Result<Option<crate::observation::turn::TurnProcessView>, ConversationStoreError> {
    let header = super::observation_turn::inherited(connection, ordinal)?;
    if header.cursor != Some(fallback) {
        return Err(storage(
            "inherited terminal seat differs from native turn header",
        ));
    }
    let counts = inherited_members(connection, ordinal)?;
    let owner = counts
        .process
        .as_ref()
        .ok_or_else(|| storage("inherited terminal owner unavailable"))?;
    if owner.conversation_id != header.id.conversation_id
        || owner.attempt_id != header.id.attempt_id
        || owner.attempt_id_source != header.id.attempt_id_source
    {
        return Err(storage(
            "inherited terminal owner differs from native turn header",
        ));
    }
    if counts.completed_response
        || counts.message_count != 0
        || counts.tool_call_count != 0
        || counts.first_cursor.is_some()
    {
        return Err(storage(
            "inherited terminal-only member evidence is inconsistent",
        ));
    }
    process_view(connection, cut, counts, Some(fallback))
}

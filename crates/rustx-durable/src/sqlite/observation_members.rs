//! Finite process facts over the original canonical/Journal membership.
use super::{Connection, ConversationStoreError, OptionalExtension, params, storage};
use crate::sqlite::statements::FixedStatements;
use rustx_types::events::types::{RuntimeEvent, RuntimeEventEnvelope};
mod storage;
pub type Captured = super::append_facts::Captured<crate::observation::AttemptMemberCounts>;
#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static READ_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_read_work() -> (usize, usize) {
    READ_WORK.with(|work| work.replace((0, 0)))
}
pub fn encode(
    value: &crate::observation::AttemptMemberCounts,
) -> Result<Vec<u8>, ConversationStoreError> {
    storage::encode(value)
}
pub fn decode(
    bytes: &[u8],
) -> Result<crate::observation::AttemptMemberCounts, ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    READ_WORK.with(|work| {
        let (decoded, reused) = work.get();
        work.set((decoded + 1, reused));
    });
    storage::decode(bytes)
}
pub fn members(
    connection: &Connection,
    attempt: &rustx_types::runtime::identity::AttemptId,
    through: u64,
) -> Result<crate::observation::AttemptMemberCounts, ConversationStoreError> {
    members_prepared(connection, attempt, through, None)
}
pub fn members_prepared(
    connection: &Connection,
    attempt: &rustx_types::runtime::identity::AttemptId,
    through: u64,
    previous: Option<&Captured>,
) -> Result<crate::observation::AttemptMemberCounts, ConversationStoreError> {
    let missing: bool = connection.query_row_cached(
        concat!("SELECT EXISTS(SELECT 1 FROM events INDEXED BY events_observation_member_holes_idx WHERE attempt_key = ", crate::sqlite::event_owner_key::attempt_parameter!("?1"), " AND sequence<=?2 AND observation_members_required=1 AND observation_members IS NULL)"),
        params![attempt.as_str(), through], |row| row.get(0),
    ).map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    if missing {
        return Err(storage("native member header unavailable"));
    }
    let bytes: Option<Vec<u8>> = connection
        .query_row_cached(
            super::event_heads::MEMBERS,
            params![attempt.as_str(), through],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    bytes.map_or_else(
        || Ok(crate::observation::AttemptMemberCounts::default()),
        |bytes| {
            // The current hole check and head selection remain authoritative.
            // An earlier append's value proves this exact cell only while its
            // bytes still match, including after intervening native writes.
            if let Some(value) = previous.and_then(|capture| capture.reuse(&bytes)) {
                #[cfg(any(test, feature = "test-hooks"))]
                READ_WORK.with(|work| {
                    let (decoded, reused) = work.get();
                    work.set((decoded, reused + 1));
                });
                Ok(value)
            } else {
                decode(&bytes)
            }
        },
    )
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
            concat!("SELECT sequence,event_timestamp FROM events INDEXED BY events_attempt_kind_idx WHERE attempt_key = ", crate::sqlite::event_owner_key::attempt_parameter!("?1"), " AND event_kind='attempt_started' AND sequence<=?2 ORDER BY sequence DESC LIMIT 1"),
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
) -> Result<(), ConversationStoreError> {
    use rustx_types::observation::content::{
        CanonicalContentComponent, CanonicalContentLocator, ContentRepresentation, ContentSource,
    };
    let position: u64 = connection
        .query_row_cached(
            "SELECT message_ordinal FROM entries WHERE message_id=?1",
            [message.as_str()],
            |row| row.get(0),
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, "native member canonical identity unavailable")
        })?;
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
        Some(
            crate::sqlite::content::descriptor(
                connection,
                conversation,
                &source,
                ContentRepresentation::CanonicalJsonV1,
            )?
            .ok_or_else(|| storage("native member identity source unavailable"))?,
        )
    };
    counts.final_message_locator = Some(locator);
    Ok(())
}
pub fn prepare_event(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    previous: Option<&Captured>,
) -> Result<
    Option<super::append_facts::Captured<crate::observation::AttemptMemberCounts>>,
    ConversationStoreError,
> {
    if !requires_members(event) {
        return Ok(None);
    }
    let Some(attempt) = &event.attempt_id else {
        return Ok(None);
    };
    let mut counts = members_prepared(
        connection,
        attempt,
        event.sequence.saturating_sub(1),
        previous,
    )?;
    counts.process = Some(process_event(connection, event, counts.process.take())?);
    if let RuntimeEvent::AttemptCompleted { finish_reason, .. } = &event.event {
        counts.completed_response = counts.final_message_locator.is_some()
            && matches!(
                finish_reason,
                rustx_types::model::finish::ModelFinishReason::Stop
                    | rustx_types::model::finish::ModelFinishReason::Refusal
            );
        return Ok(Some(super::append_facts::Captured {
            bytes: encode(&counts)?,
            value: counts,
        }));
    }
    let RuntimeEvent::AssistantMessageCommitted {
        message_id,
        aborted,
    } = &event.event
    else {
        return Ok(Some(super::append_facts::Captured {
            bytes: encode(&counts)?,
            value: counts,
        }));
    };
    counts.completed_response = false;
    let header = super::observation::message(connection, message_id)?
        .ok_or_else(|| storage("committed native message header absent"))?;
    counts.message_count = counts
        .message_count
        .checked_add(1)
        .ok_or_else(|| storage("native process message count exhausted"))?;
    counts.tool_call_count = counts
        .tool_call_count
        .checked_add(header.tool_call_count)
        .ok_or_else(|| storage("native process Tool count exhausted"))?;
    let cursor:Option<u64>=connection.query_row_cached("SELECT position FROM transcript_entries WHERE native_reference_kind='message' AND native_reference_id=?1",[message_id.as_str()],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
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
        member_identity(connection, &event.conversation_id, &mut counts, message_id)?;
    }
    Ok(Some(super::append_facts::Captured {
        bytes: encode(&counts)?,
        value: counts,
    }))
}
pub fn seed_members(
    connection: &Connection,
    seed: &crate::LineageSeed,
) -> Result<(), ConversationStoreError> {
    for (ordinal, turn) in seed.turns().iter().enumerate() {
        let mut counts = crate::observation::AttemptMemberCounts {
            process: Some(crate::observation::MemberProcessHeader {
                conversation_id: turn.id.conversation_id.clone(),
                attempt_id: (turn.id.attempt_id.as_str().len() <= 512)
                    .then(|| turn.id.attempt_id.clone()),
                attempt_id_source: if turn.id.attempt_id.as_str().len() > 512 {
                    Some(super::observation_identity::inherited(
                        connection,
                        crate::observation::turn::InheritedAttemptIdentityKind::Turn,
                        ordinal as u64,
                    )?)
                } else {
                    None
                },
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
            let cursor:Option<u64>=connection.query_row_cached("SELECT position FROM transcript_entries WHERE native_reference_kind='message' AND native_reference_id=?1",[id.as_str()],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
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
        let response = seed.completed_responses().iter().find(|response| {
            response.origin.conversation_id == turn.id.conversation_id
                && response.origin.attempt_id == turn.id.attempt_id
        });
        if let Some(response) = response {
            let conversation: String = connection
                .query_row(
                    "SELECT conversation_id FROM rustx_store WHERE id=1",
                    [],
                    |row| row.get(0),
                )
                .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
            member_identity(
                connection,
                &rustx_types::runtime::identity::ConversationId::new(conversation),
                &mut counts,
                &response.closing_message_id,
            )?;
            counts.completed_response = true;
        }
        connection
            .execute(
                "UPDATE document_revisions SET observation_members=?2 WHERE kind='turn_provenance' AND scope=(SELECT conversation_id FROM rustx_store WHERE id=1) AND provenance_ordinal=?1",
                params![ordinal, encode(&counts)?],
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    }
    Ok(())
}
pub fn message_members(
    connection: &Connection,
    message_id: &rustx_types::runtime::identity::MessageId,
    through: u64,
) -> Result<Option<crate::observation::AttemptMemberCounts>, ConversationStoreError> {
    let bytes:Option<Option<Vec<u8>>>=connection.query_row("SELECT p.observation_members FROM entries m JOIN document_revisions p ON p.scope=m.conversation_id AND p.kind='turn_provenance' AND p.key=CAST(m.turn_ordinal AS TEXT) WHERE m.message_id=?1",[message_id.as_str()],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    if let Some(bytes) = bytes {
        let bytes = bytes.ok_or_else(|| storage("inherited member header unavailable"))?;
        return decode(&bytes).map(Some);
    }
    let attempt:Option<Option<String>>=connection.query_row("SELECT attempt_id FROM events INDEXED BY events_message_id_kind_idx WHERE event_message_id=?1 AND event_kind='assistant_message_committed' AND sequence<=?2 ORDER BY sequence DESC LIMIT 1",params![message_id.as_str(),through],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    attempt
        .flatten()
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
) -> Result<crate::observation::AttemptMemberCounts, ConversationStoreError> {
    let bytes: Option<Vec<u8>> = connection
        .query_row_cached(
            "SELECT observation_members FROM events WHERE sequence=?1",
            [sequence],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        .flatten();
    decode_members(bytes)
}

fn inherited_terminal_at(
    connection: &Connection,
    cut: &crate::observation::ObservationReadCut,
    transcript: u64,
) -> Result<Option<crate::observation::turn::TurnProcessView>, ConversationStoreError> {
    let reference: Option<Option<String>> = connection.query_row(
        "SELECT CASE WHEN typeof(native_reference_id)='text' AND length(CAST(native_reference_id AS BLOB))<=16 THEN native_reference_id END FROM transcript_entries WHERE position=?1 AND position<=?2 AND native_reference_kind='inherited_turn'",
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
    let position: Option<u64> = connection.query_row(
        "SELECT message_ordinal FROM entries INDEXED BY entries_native_transcript_idx WHERE native_transcript=?1 AND native_transcript IS NOT NULL AND message_ordinal<=?2",
        params![transcript, cut.ledger_through], |row|row.get(0),
    ).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let Some(mut position) = position else {
        if let Some(process) = inherited_terminal_at(connection, cut, transcript)? {
            return Ok(Some(process));
        }
        let sequence:Option<u64>=connection.query_row("SELECT sequence FROM events INDEXED BY events_observation_transcript_idx WHERE observation_transcript=?1 AND observation_transcript IS NOT NULL AND sequence<=?2 AND observation_kind IN ('attempt_failed','attempt_cancelled','attempt_timed_out','attempt_limit_exceeded')",params![transcript,cut.read.journal],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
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
        "SELECT json_extract(header_json,'$.role') FROM transcript_entries INDEXED BY transcript_entries_ledger_idx WHERE ledger_position=?1 AND ledger_position IS NOT NULL AND position=?2 AND journal_position<=?3",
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
        "SELECT turn_ordinal FROM entries WHERE message_ordinal=?1 AND membership_digest IS NOT NULL",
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
        let bytes: Option<Vec<u8>> = connection
            .query_row(
                "SELECT observation_members FROM document_revisions WHERE kind='turn_provenance' AND scope=(SELECT conversation_id FROM rustx_store WHERE id=1) AND provenance_ordinal=?1",
                [ordinal],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        decode_members(bytes)?
    } else {
        let missing: bool = connection.query_row_cached("SELECT EXISTS(SELECT 1 FROM events INDEXED BY events_owner_holes_idx WHERE observation_owner_holes>0 AND observation_owner_holes IN (4,5,6,7) AND sequence<=?1)", [cut.read.journal], |row|row.get(0)).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        if missing {
            return Err(storage("native member header unavailable"));
        }
        let anchor: Option<Option<u64>> = connection.query_row("SELECT observation_member_anchor FROM events INDEXED BY events_observation_assistant_ledger_idx WHERE observation_assistant_ledger=?1 AND observation_assistant_ledger IS NOT NULL AND sequence<=?2 ORDER BY sequence DESC LIMIT 1", params![position,cut.read.journal], |row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        let Some(anchor) = anchor.flatten() else {
            return Ok(None);
        };
        let bytes: Option<Vec<u8>> = connection.query_row("SELECT observation_members FROM events INDEXED BY events_observation_member_anchor_idx WHERE observation_member_anchor=?1 AND observation_members IS NOT NULL AND sequence<=?2 ORDER BY sequence DESC LIMIT 1", params![anchor,cut.read.journal], |row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        decode_members(bytes)?
    };
    process_view(connection, cut, counts, None)
}
fn decode_members(
    bytes: Option<Vec<u8>>,
) -> Result<crate::observation::AttemptMemberCounts, ConversationStoreError> {
    let bytes = bytes.ok_or_else(|| storage("native member header unavailable"))?;
    decode(&bytes)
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
    let bytes: Option<Vec<u8>> = connection
        .query_row(
            "SELECT observation_members FROM document_revisions WHERE kind='turn_provenance' AND scope=(SELECT conversation_id FROM rustx_store WHERE id=1) AND provenance_ordinal=?1",
            [ordinal],
            |row| row.get(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let counts = decode_members(bytes)?;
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

#[cfg(test)]
mod plan_reuse_tests {
    use super::*;
    use rusqlite::StatementStatus;
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn member_lookup_reuses_plan_but_reads_current_row() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE events(sequence INTEGER PRIMARY KEY, observation_members BLOB)",
            )
            .unwrap();
        let mut members = crate::observation::AttemptMemberCounts::default();
        connection
            .execute(
                "INSERT INTO events VALUES(1, ?1)",
                [encode(&members).unwrap()],
            )
            .unwrap();
        let prepares = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&prepares);
        connection
            .authorizer(Some(move |context: AuthContext<'_>| {
                if matches!(
                    context.action,
                    AuthAction::Read {
                        table_name: "events",
                        column_name: "observation_members"
                    }
                ) {
                    count.fetch_add(1, Ordering::SeqCst);
                }
                Authorization::Allow
            }))
            .unwrap();
        assert_eq!(at_sequence(&connection, 1).unwrap(), members);
        assert!(prepares.swap(0, Ordering::SeqCst) > 0);
        let sql = "SELECT observation_members FROM events WHERE sequence=?1";
        let statement = connection.prepare_cached(sql).unwrap();
        let steps = statement.get_status(StatementStatus::VmStep);
        assert!(steps > 0);
        statement.reset_status(StatementStatus::VmStep);
        drop(statement);
        members.message_count = 3;
        connection
            .execute(
                "UPDATE events SET observation_members=?1 WHERE sequence=1",
                [encode(&members).unwrap()],
            )
            .unwrap();
        prepares.store(0, Ordering::SeqCst);
        assert_eq!(at_sequence(&connection, 1).unwrap(), members);
        assert_eq!(prepares.load(Ordering::SeqCst), 0);
        assert_eq!(
            connection
                .prepare_cached(sql)
                .unwrap()
                .get_status(StatementStatus::VmStep),
            steps
        );
    }
}

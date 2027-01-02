//! Finite immutable evidence prepared by the existing native write transaction.
//! A derived-read failure leaves the semantic commit intact and its receipt absent.
use super::{Arc, Connection, ConversationId};
use crate::CanonicalObservationBatch;
use crate::observation::{
    ModelTurnObservationBoundary, NativeObservationBatch, NativeObservationTransition,
    ObservationEventWitness, ObservationReadCut,
};
use crate::sqlite::statements::FixedStatements;
use rustx_events::types::RuntimeEventEnvelope;

fn witness(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
) -> Option<ObservationEventWitness> {
    super::observation_event::witness(connection, event.sequence, event.sequence)
        .ok()
        .flatten()
}
fn batch(
    connection: &Connection,
    read_cut: ObservationReadCut,
    range: (u64, u64),
    canonical: Option<Arc<CanonicalObservationBatch>>,
    transition: NativeObservationTransition,
) -> Option<Arc<NativeObservationBatch>> {
    batch_with_evidence(connection, read_cut, range, canonical, transition, None)
}
fn transition_evidence<'a>(
    connection: &Connection,
    (first, end): (u64, u64),
    transition: &'a NativeObservationTransition,
) -> (Option<&'a ObservationEventWitness>, bool) {
    use NativeObservationTransition as Transition;
    let missing = || {
        connection
            .query_row_cached(
                "SELECT EXISTS(SELECT 1 FROM entries INDEXED BY entries_journal_observation_unavailable_idx
                 WHERE conversation_id=rustx_conversation_row() AND wire_sequence>=?1 AND wire_sequence<=?2 AND observation_unavailable=1)",
                super::params![first, end],
                |row| row.get(0),
            )
            .unwrap_or(true)
    };
    let (last, unavailable) = match transition {
        Transition::Single(w) | Transition::Adoption(w) | Transition::Compaction(w) => {
            (w, w.source_unavailable)
        }
        Transition::AttemptFirstTurn { attempt, turn } => (
            turn.as_ref(),
            attempt.source_unavailable || turn.source_unavailable,
        ),
        Transition::WorkflowTerminal { terminal, output } => (
            output.as_ref(),
            terminal.source_unavailable || output.source_unavailable,
        ),
        Transition::RequestStart {
            started,
            contributions,
            contribution_total,
            ..
        } => {
            let last = contributions.last().unwrap_or(started);
            let unavailable = if contributions.len() as u64 == *contribution_total {
                started.source_unavailable || contributions.iter().any(|w| w.source_unavailable)
            } else {
                missing()
            };
            (last, unavailable)
        }
        Transition::ModelTurnSettlement {
            provider,
            canonical,
            boundary,
            ..
        } => {
            let mut missing = provider.source_unavailable || canonical.source_unavailable;
            let last = match boundary {
                None => canonical,
                Some(ModelTurnObservationBoundary::Completed { turn, attempt }) => {
                    missing |= turn.source_unavailable;
                    attempt
                }
                Some(ModelTurnObservationBoundary::Adopted { turn, adoption, .. }) => {
                    missing |= turn.source_unavailable;
                    adoption
                }
                Some(ModelTurnObservationBoundary::PendingHooks { turn }) => turn,
            };
            (last.as_ref(), missing || last.source_unavailable)
        }
    };
    (Some(last), unavailable)
}
fn batch_with_evidence(
    connection: &Connection,
    read_cut: ObservationReadCut,
    range: (u64, u64),
    canonical: Option<Arc<CanonicalObservationBatch>>,
    transition: NativeObservationTransition,
    event: Option<&RuntimeEventEnvelope>,
) -> Option<Arc<NativeObservationBatch>> {
    let (last, source_unavailable) = transition_evidence(connection, range, &transition);
    let terminal = last.filter(|witness| {
        matches!(
            witness.event_kind.as_str(),
            "attempt_completed" | "attempt_failed"
        )
    });
    let event = event.filter(|event| {
        event.attempt_id.is_some() && terminal.is_some_and(|w| w.sequence == event.sequence)
    });
    let (failure, failure_deferred, failure_readable_end, finish_reason_deferred) = match event
        .map(|e| &e.event)
    {
        Some(rustx_events::types::RuntimeEvent::AttemptFailed { error, .. }) => {
            let (failure, deferred) = crate::observation::failure::finite_attempt_failure(error);
            (
                Some(failure),
                deferred,
                super::observation_execution::failure_bytes(error).ok()?,
                false,
            )
        }
        Some(rustx_events::types::RuntimeEvent::AttemptCompleted { finish_reason, .. }) => (
            None,
            false,
            0,
            super::observation_execution::finite_finish_reason(finish_reason).1,
        ),
        _ => (None, false, 0, false),
    };
    let finish_reason = terminal
        .filter(|witness| witness.event_kind == "attempt_completed" && witness.deferred)
        .and_then(|witness| {
            witness
                .fields
                .iter()
                .find(|field| field.path == ["event", "finish_reason"])
                .map(|field| crate::observation::NativeObservationFieldRef {
                    sequence: witness.sequence,
                    path: field.path.clone(),
                    encoded_bytes: field.encoded_bytes,
                })
        });
    let trace_total = last
        .filter(|value| value.sequence == read_cut.read.journal)
        .and_then(|value| value.trace_total);
    let closes_attempt = terminal.is_some()
        || last.is_some_and(|witness| {
            matches!(
                witness.event_kind.as_str(),
                "attempt_cancelled" | "attempt_timed_out" | "attempt_limit_exceeded"
            )
        });
    let refresh_pending = closes_attempt && read_cut.read.pending_total > 0;
    let terminal_pending = if refresh_pending {
        let mut receipt = pending_page(connection, &read_cut.read, None, None, None)?;
        Arc::make_mut(&mut receipt).native_release_sequence = Some(range.1);
        Some(receipt)
    } else {
        None
    };
    Some(Arc::new(NativeObservationBatch {
        trace_total: trace_total.or_else(|| {
            super::observation_statistics::trace_total(connection, read_cut.read.journal).ok()
        }),
        pending: terminal_pending,
        source_unavailable: source_unavailable
            || canonical
                .as_ref()
                .is_some_and(|canonical| canonical.source_unavailable),
        failure_deferred,
        failure_readable_end,
        failure_sequence: event.map(|e| e.sequence),
        finish_reason_deferred,
        failure,
        finish_reason,
        read_cut,
        journal_range: Some(range),
        canonical,
        transition,
    }))
}
#[cfg(any(test, feature = "test-hooks"))]
pub fn single(
    connection: &Connection,
    conversation: &ConversationId,
    event: &RuntimeEventEnvelope,
) -> Option<Arc<NativeObservationBatch>> {
    single_witness(
        connection,
        super::observation::cut(connection, conversation).ok()?,
        witness(connection, event)?,
        event,
    )
}

pub(super) fn compaction(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
) -> Option<Arc<NativeObservationBatch>> {
    let (position,json):(u64,String)=connection.query_row_cached(
        "SELECT id,CASE WHEN octet_length(record->'$.read_cut')<=4096 THEN record->'$.read_cut' END
         FROM entries WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?1 AND context=3",
        [event.sequence], |row| Ok((row.get(0)?,row.get(1)?))).ok()?;
    let cut: ObservationReadCut = serde_json::from_str(&json).ok()?;
    if cut.read.through != position
        || cut.read.journal != event.sequence
        || cut.read.conversation_id != event.conversation_id
        || cut.ledger_through != cut.read.ledger_through
        || cut.transcript_total != cut.read.transcript_total
        || cut.surface_revision != cut.read.surface_revision
    {
        return None;
    }
    let source = super::observation_event::capture(connection, event, None).ok()??;
    let mut header = source.witness;
    header.source_unavailable |= !source.available;
    single_witness(connection, cut, header, event)
}

pub(super) fn single_witness(
    connection: &Connection,
    read_cut: ObservationReadCut,
    witness: ObservationEventWitness,
    event: &RuntimeEventEnvelope,
) -> Option<Arc<NativeObservationBatch>> {
    let sequence = witness.sequence;
    let transition = NativeObservationTransition::Single(witness);
    batch_with_evidence(
        connection,
        read_cut,
        (sequence, sequence),
        None,
        transition,
        Some(event),
    )
}
pub type PreparedEvent<'a> = (
    &'a RuntimeEventEnvelope,
    Option<&'a ObservationEventWitness>,
);
fn header((_, capture): PreparedEvent<'_>) -> Option<Box<ObservationEventWitness>> {
    Some(Box::new(capture?.clone()))
}

pub enum ModelTurnBoundaryEvents<'a> {
    PendingHooks {
        turn: PreparedEvent<'a>,
    },
    Completed {
        turn: PreparedEvent<'a>,
        attempt: PreparedEvent<'a>,
    },
    Adopted {
        turn: PreparedEvent<'a>,
        adoption: &'a RuntimeEventEnvelope,
        canonical: Arc<CanonicalObservationBatch>,
    },
}

pub(super) fn attempt_first_turn(
    connection: &crate::sqlite::WriteTx<'_, '_>,
    tail: &super::journal::JournalTail,
    attempt: PreparedEvent<'_>,
    turn: PreparedEvent<'_>,
) -> Option<Arc<NativeObservationBatch>> {
    if !connection.observed {
        return None;
    }
    batch(
        connection,
        tail.cut(connection, &attempt.0.conversation_id).ok()?,
        (attempt.0.sequence, turn.0.sequence),
        None,
        NativeObservationTransition::AttemptFirstTurn {
            attempt: header(attempt)?,
            turn: header(turn)?,
        },
    )
}

/// One receipt for the ordered facts of the already atomic model-output write.
pub fn model_turn_settlement(
    connection: &Connection,
    provider: PreparedEvent<'_>,
    canonical: (
        &super::journal::PersistedEvent,
        Arc<CanonicalObservationBatch>,
    ),
    boundary: Option<ModelTurnBoundaryEvents<'_>>,
    pending: Option<Arc<crate::PendingObservationReceipt>>,
) -> Option<Arc<NativeObservationBatch>> {
    let pending_unavailable =
        matches!(boundary, Some(ModelTurnBoundaryEvents::Adopted { .. })) && pending.is_none();
    let first = provider.0.sequence;
    let provider = header(provider)?;
    let canonical_witness = header((&canonical.0.event, canonical.0.witness.as_ref()))?;
    let mut terminal = None;
    let boundary = match boundary {
        Some(ModelTurnBoundaryEvents::PendingHooks { turn }) => {
            Some(ModelTurnObservationBoundary::PendingHooks {
                turn: header(turn)?,
            })
        }
        Some(ModelTurnBoundaryEvents::Completed { turn, attempt }) => {
            terminal = Some(attempt.0);
            Some(ModelTurnObservationBoundary::Completed {
                turn: header(turn)?,
                attempt: header(attempt)?,
            })
        }
        Some(ModelTurnBoundaryEvents::Adopted {
            turn,
            adoption,
            canonical,
        }) => {
            let receipt = adoption
                .observation
                .as_ref()?
                .get::<NativeObservationBatch>()?;
            let NativeObservationTransition::Adoption(value) = &receipt.transition else {
                return None;
            };
            Some(ModelTurnObservationBoundary::Adopted {
                turn: header(turn)?,
                adoption: Box::new(value.clone()),
                canonical,
            })
        }
        None => None,
    };
    let latest = match &boundary {
        Some(ModelTurnObservationBoundary::Adopted { canonical, .. }) => canonical,
        _ => &canonical.1,
    };
    let last = latest.read_cut.read.journal;
    let unavailable = pending_unavailable || canonical.1.source_unavailable;
    let mut receipt = batch_with_evidence(
        connection,
        latest.read_cut.clone(),
        (first, last),
        Some(Arc::clone(latest)),
        NativeObservationTransition::ModelTurnSettlement {
            provider,
            canonical: canonical_witness,
            assistant: canonical.1,
            boundary,
        },
        terminal,
    )?;
    let receipt_value = Arc::get_mut(&mut receipt)?;
    if pending.is_some() {
        receipt_value.pending = pending;
    }
    receipt_value.source_unavailable |= unavailable;
    Some(receipt)
}

pub fn canonical(
    connection: &crate::sqlite::WriteTx<'_, '_>,
    event: &RuntimeEventEnvelope,
    capture: Option<ObservationEventWitness>,
    canonical: Option<Arc<CanonicalObservationBatch>>,
) -> Option<Arc<NativeObservationBatch>> {
    let canonical = canonical?;
    let value = capture?;
    let transition = match event.event {
        rustx_events::types::RuntimeEvent::CompactionCompleted { .. } => {
            NativeObservationTransition::Compaction(value)
        }
        rustx_events::types::RuntimeEvent::InboundTurnAdopted { .. } => {
            NativeObservationTransition::Adoption(value)
        }
        _ => NativeObservationTransition::Single(value),
    };
    batch_with_evidence(
        connection,
        canonical.read_cut.clone(),
        (event.sequence, event.sequence),
        Some(canonical),
        transition,
        Some(event),
    )
}
pub fn request_start(
    connection: &Connection,
    read_cut: impl FnOnce() -> Option<crate::observation::ObservationReadCut>,
    started: Option<ObservationEventWitness>,
    emissions: &[RuntimeEventEnvelope],
    canonical: Option<Arc<CanonicalObservationBatch>>,
    snapshot: &crate::model::snapshot::RequestSnapshot,
    sources: &[crate::StatusObservationSource],
) -> Option<Arc<NativeObservationBatch>> {
    let started = started?;
    let contributions = emissions
        .iter()
        .take(8)
        .map(|event| witness(connection, event))
        .collect::<Option<Vec<_>>>()?;
    batch(
        connection,
        match &canonical {
            Some(batch) => batch.read_cut.clone(),
            None => read_cut()?,
        },
        (
            started.sequence,
            emissions
                .last()
                .map_or(started.sequence, |event| event.sequence),
        ),
        canonical,
        NativeObservationTransition::RequestStart {
            statuses: sources
                .iter()
                .filter_map(|source| {
                    let contribution = snapshot
                        .contributions
                        .get(usize::try_from(source.contribution_ordinal).ok()?)?;
                    let rustx_model::context::contribution::ContributionPresentation::AgentStatus(
                        status,
                    ) = contribution.presentation.as_ref()?;
                    Some(crate::observation::status::prepared_status(
                        &snapshot.identity.attempt_id,
                        snapshot.identity.turn.as_str().parse().ok()?,
                        &contribution.message_id,
                        &contribution.opportunities,
                        contribution.post_tool_batch_anchor,
                        status,
                        Some(source),
                    ))
                })
                .collect(),
            started,
            contributions,
            contribution_total: emissions.len() as u64,
        },
    )
}
#[must_use]
pub fn positive_status(
    status: &rustx_transcript::tools::types::ToolExecutionStatus,
) -> rustx_transcript::tools::types::ToolExecutionStatus {
    use rustx_transcript::tools::types::ToolExecutionStatus as Status;
    fn prefix(text: &str) -> String {
        let mut end = text.len().min(256);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text[..end].into()
    }
    match status {
        Status::Success => Status::Success,
        Status::TimedOut => Status::TimedOut,
        Status::Failed { error } => Status::Failed {
            error: prefix(error),
        },
        Status::Denied { reason } => Status::Denied {
            reason: prefix(reason),
        },
        Status::OutcomeUnknown { detail } => Status::OutcomeUnknown {
            detail: prefix(detail),
        },
        Status::Cancelled { reason, phase } => Status::Cancelled {
            reason: *reason,
            phase: *phase,
        },
    }
}
pub(super) fn tool_commit(
    connection: &crate::sqlite::WriteTx<'_, '_>,
    events: &mut [RuntimeEventEnvelope],
    last: Option<ObservationEventWitness>,
    canonical: Option<Arc<CanonicalObservationBatch>>,
) {
    if !connection.observed {
        return;
    }
    let receipt = (|| {
        let first = events.first()?;
        let mut witness = last?;
        witness.source_unavailable |= connection.display_error();
        let cut = match &canonical {
            Some(batch) => batch.read_cut.clone(),
            None => super::observation::cut(connection, &first.conversation_id).ok()?,
        };
        batch(
            connection,
            cut,
            (first.sequence, witness.sequence),
            canonical,
            NativeObservationTransition::Single(witness),
        )
    })()
    .map(rustx_events::types::EphemeralObservation::new);
    for event in events {
        event.observation.clone_from(&receipt);
    }
}
pub fn workflow_terminal(
    connection: &crate::sqlite::WriteTx<'_, '_>,
    store: &super::Session,
    terminal: &RuntimeEventEnvelope,
    output: &RuntimeEventEnvelope,
) -> Option<Arc<NativeObservationBatch>> {
    if !connection.observed {
        return None;
    }
    batch(
        connection,
        super::observation::cut(connection, &store.conversation_id).ok()?,
        (terminal.sequence, output.sequence),
        None,
        NativeObservationTransition::WorkflowTerminal {
            terminal: Box::new(witness(connection, terminal)?),
            output: Box::new(witness(connection, output)?),
        },
    )
}

pub fn pending(
    connection: &crate::sqlite::WriteTx<'_, '_>,
    read_cut: &crate::reading::ConversationReadCut,
    selected: Option<u64>,
    removed_sequence: Option<u64>,
    adopted: Option<(u64, u64)>,
) -> Option<Arc<crate::PendingObservationReceipt>> {
    if !connection.observed {
        return None;
    }
    pending_page(connection, read_cut, selected, removed_sequence, adopted)
}

fn pending_page(
    connection: &Connection,
    read_cut: &crate::reading::ConversationReadCut,
    selected: Option<u64>,
    removed_sequence: Option<u64>,
    adopted: Option<(u64, u64)>,
) -> Option<Arc<crate::PendingObservationReceipt>> {
    use crate::observation::{HEADER_PAGE_MAX, PendingPosition};
    let read = |position| {
        super::observation::pending_headers(connection, read_cut, position, HEADER_PAGE_MAX).ok()
    };
    let mut page = read(PendingPosition::AfterSequence(0))?;
    let empty_lane = page.next_offset.is_none() && page.headers.iter().all(|header| {
        matches!(&header.message.display, Some(rustx_transcript::message::types::MessageBlock::User(message))
            if message.kind != rustx_transcript::message::types::InboundKind::QueuedMessage)
    });
    let (followup_total, mut followups) = if empty_lane {
        (0, Vec::new())
    } else {
        let lane = read(PendingPosition::FollowupOffset(0))?;
        (lane.total, lane.headers)
    };
    for header in page.headers.iter_mut().chain(&mut followups) {
        header.message.content.clear();
        header.message.collections.clear();
        header.message.locator = None;
    }
    let mut selected = selected.and_then(|sequence| {
        if let Some(item) = page.headers.iter().find(|item| item.sequence == sequence) {
            return Some(item.clone());
        }
        super::observation::pending_headers(
            connection,
            read_cut,
            PendingPosition::AfterSequence(sequence.checked_sub(1)?),
            1,
        )
        .ok()?
        .headers
        .into_iter()
        .next()
        .filter(|header| header.sequence == sequence)
    });
    if let Some(header) = &mut selected {
        header.message.content.clear();
        header.message.collections.clear();
        header.message.locator = None;
    }
    Some(Arc::new(crate::PendingObservationReceipt {
        native_release_sequence: None,
        total: read_cut.pending_total,
        pending_through: read_cut.pending_through,
        read_cut: read_cut.clone(),
        head: page.headers,
        followup_total,
        followups,
        selected,
        removed_sequence,
        adopted_through: adopted.map(|(through, _)| through),
        adopted_count: adopted.map(|(_, count)| count),
    }))
}

/// Read evidence belongs to the request transaction that actually committed its Context.
pub fn status_sources(
    connection: &Connection,
    conversation: &ConversationId,
    snapshot: &crate::model::snapshot::RequestSnapshot,
) -> Vec<crate::StatusObservationSource> {
    use rustx_observation::content::{
        CanonicalContentComponent as Component, CanonicalContentLocator as Locator,
        ContentRepresentation as Rep, ContentSource,
    };
    snapshot.contributions.iter().enumerate().filter_map(|(ordinal, contribution)| {
        if !snapshot.request_context_ids.contains(&contribution.message_id) { return None; }
        contribution.presentation.as_ref()?;
        let position: u64 = connection.query_row_cached("SELECT message_ordinal FROM conversation_entries WHERE message_id=?1",[contribution.message_id.as_str()],|row|row.get(0)).ok()?;
        let locator = Locator::ByLedgerPosition {position};
        let reference = |locator: &Locator, component: Component, representation: Rep| crate::sqlite::content::descriptor(connection,conversation,&ContentSource::CanonicalMessageBlock {component,locator:locator.clone(),block_index:rustx_transcript::message::types::ContentBlockIndex::new(0)},representation).ok().flatten();
        let target = contribution.opportunities.fresh_inbound.as_ref().and_then(|fresh| connection.query_row("SELECT message_ordinal,CASE WHEN transcript_kind='message' THEN position END FROM conversation_entries WHERE message_id=?1",[fresh.target_message_id.as_str()],|row|Ok((row.get::<_,u64>(0)?,row.get::<_,Option<u64>>(1)?))).ok());
        let target_locator=target.map(|(position,_)|Locator::ByLedgerPosition {position});
        Some(crate::StatusObservationSource {
            contribution_ordinal:ordinal as u64,
            request_id:snapshot.request_id.clone(),
            rendered_ref:reference(&locator,Component::Payload,Rep::Utf8Text),
            target_metadata_ref:target_locator.as_ref().and_then(|target|reference(target,Component::MessageMetadata,Rep::CanonicalJsonV1)),
            locator,
            target_locator,
            target_transcript:target.and_then(|(_,cursor)|cursor.map(rustx_transcript::durable::canonical::TranscriptCursor::new)),
        })
    }).collect()
}

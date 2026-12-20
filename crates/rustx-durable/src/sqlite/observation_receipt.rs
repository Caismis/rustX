//! Finite immutable evidence prepared by the existing native write transaction.
//! A derived-read failure leaves the semantic commit intact and its receipt absent.
use super::{Arc, Connection, ConversationId};
use crate::CanonicalObservationBatch;
use crate::observation::{
    ModelTurnObservationBoundary, NativeObservationBatch, NativeObservationTransition,
    NativeToolResultCommit, ObservationEventWitness,
};
use crate::sqlite::statements::FixedStatements;
use rustx_types::events::types::RuntimeEventEnvelope;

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
    conversation: &ConversationId,
    range: Option<(u64, u64)>,
    canonical: Option<Arc<CanonicalObservationBatch>>,
    transition: NativeObservationTransition,
) -> Option<Arc<NativeObservationBatch>> {
    let summary = terminal_witness(&transition).and_then(|witness| {
        super::observation_execution::summary_at_sequence(connection, witness.sequence)
            .ok()
            .flatten()
    });
    batch_with_summary(
        connection,
        conversation,
        range,
        canonical,
        transition,
        summary,
        None,
    )
}
fn terminal_witness(transition: &NativeObservationTransition) -> Option<&ObservationEventWitness> {
    match transition {
        NativeObservationTransition::Single(witness)
            if matches!(
                witness.event_kind.as_str(),
                "attempt_failed" | "attempt_completed"
            ) =>
        {
            Some(witness)
        }
        NativeObservationTransition::ModelTurnSettlement {
            boundary: Some(ModelTurnObservationBoundary::Completed { attempt, .. }),
            ..
        } => Some(attempt.as_ref()),
        _ => None,
    }
}
fn batch_with_summary(
    connection: &Connection,
    conversation: &ConversationId,
    range: Option<(u64, u64)>,
    canonical: Option<Arc<CanonicalObservationBatch>>,
    transition: NativeObservationTransition,
    summary: Option<crate::observation::AttemptExecutionSummary>,
    trace_total: Option<u64>,
) -> Option<Arc<NativeObservationBatch>> {
    let terminal = terminal_witness(&transition);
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
    let source_unavailable = match (range, &transition) {
        (Some((first, last)), NativeObservationTransition::Single(witness))
            if first == last && first == witness.sequence => witness.source_unavailable,
        _ => range.is_some_and(|(first,last)| connection.query_row_cached("SELECT EXISTS(SELECT 1 FROM entries INDEXED BY entries_journal_observation_unavailable_idx WHERE conversation_id=rustx_conversation_row() AND wire_sequence>=?1 AND wire_sequence<=?2 AND observation_unavailable=1)",super::params![first,last],|row|row.get(0)).unwrap_or(true)),
    };
    let read_cut = super::observation::cut(connection, conversation).ok()?;
    // A terminal commit can move required results into the followup lane
    // without changing the pending count. Publish the new page at that cut.
    let closes_attempt = terminal.is_some()
        || matches!(&transition,
        NativeObservationTransition::Single(witness)
            if matches!(witness.event_kind.as_str(), "attempt_cancelled" | "attempt_timed_out" | "attempt_limit_exceeded"));
    let mut terminal_pending = None;
    if closes_attempt && read_cut.read.pending_total > 0 {
        let mut receipt = pending(connection, conversation, None, None, None)?;
        Arc::make_mut(&mut receipt).native_release_sequence = range.map(|(_, last)| last);
        terminal_pending = Some(receipt);
    }
    Some(Arc::new(NativeObservationBatch {
        trace_total: trace_total.or_else(|| {
            super::observation_statistics::trace_total(connection, read_cut.read.journal).ok()
        }),
        pending: terminal_pending,
        source_unavailable: source_unavailable
            || canonical
                .as_ref()
                .is_some_and(|canonical| canonical.source_unavailable),
        failure_deferred: summary
            .as_ref()
            .is_some_and(|summary| summary.failure_deferred),
        failure_readable_end: summary
            .as_ref()
            .map_or(0, |summary| summary.failure_readable_end),
        failure_sequence: summary
            .as_ref()
            .and_then(|summary| summary.terminal_sequence),
        finish_reason_deferred: summary
            .as_ref()
            .is_some_and(|summary| summary.finish_reason_deferred),
        failure: summary.and_then(|summary| summary.failure),
        finish_reason,
        read_cut,
        journal_range: range,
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
    single_prepared(connection, conversation, event, None, None, None)
}
/// `trace_total` is the native Trace count through this event when the
/// caller's own transaction already derived it from the rows it read and the
/// row it just inserted; otherwise the count is read from storage.
pub fn single_prepared(
    connection: &Connection,
    conversation: &ConversationId,
    event: &RuntimeEventEnvelope,
    witness: Option<&super::observation_event::Captured>,
    execution: Option<&super::observation_execution::Captured>,
    trace_total: Option<u64>,
) -> Option<Arc<NativeObservationBatch>> {
    let witness = stored_events(connection, &[(event, witness)])?.pop()?;
    single_witness(
        connection,
        conversation,
        event.sequence,
        witness,
        execution,
        trace_total,
    )
}

/// The prepared append proved that no trigger could change the inserted bytes.
pub fn single_inserted(
    connection: &Connection,
    conversation: &ConversationId,
    capture: &super::observation_event::Captured,
    unavailable: bool,
    execution: Option<&super::observation_execution::Captured>,
    trace_total: u64,
) -> Option<Arc<NativeObservationBatch>> {
    let witness =
        super::observation_event::decode_witness(&capture.bytes, unavailable, Some(capture))
            .ok()?;
    single_witness(
        connection,
        conversation,
        witness.sequence,
        witness,
        execution,
        Some(trace_total),
    )
}

fn single_witness(
    connection: &Connection,
    conversation: &ConversationId,
    sequence: u64,
    witness: ObservationEventWitness,
    execution: Option<&super::observation_execution::Captured>,
    trace_total: Option<u64>,
) -> Option<Arc<NativeObservationBatch>> {
    let transition = NativeObservationTransition::Single(witness);
    let summary = terminal_witness(&transition).and_then(|witness| {
        super::observation_execution::summary_at_sequence_prepared(
            connection,
            witness.sequence,
            execution,
        )
        .ok()
        .flatten()
    });
    batch_with_summary(
        connection,
        conversation,
        Some((sequence, sequence)),
        None,
        transition,
        summary,
        trace_total,
    )
}
pub type PreparedEvent<'a> = (
    &'a RuntimeEventEnvelope,
    Option<&'a super::append_facts::Facts>,
);
type WitnessRequest<'a> = (
    &'a RuntimeEventEnvelope,
    Option<&'a super::observation_event::Captured>,
);
fn witness_request((event, facts): PreparedEvent<'_>) -> WitnessRequest<'_> {
    (event, facts.and_then(|facts| facts.witness.as_ref()))
}

fn stored_events(
    connection: &Connection,
    inputs: &[WitnessRequest<'_>],
) -> Option<Vec<ObservationEventWitness>> {
    if inputs.is_empty() || inputs.len() > 4 {
        return None;
    }
    let sequence: [Option<u64>; 4] =
        std::array::from_fn(|index| inputs.get(index).map(|(event, _)| event.sequence));
    let mut statement = connection.prepare_cached("SELECT e.wire_sequence,e.observation_witness,e.observation_unavailable FROM conversation_entries e WHERE e.wire_sequence IN(?1,?2,?3,?4)").ok()?;
    let mut rows = statement
        .query(super::params![
            sequence[0],
            sequence[1],
            sequence[2],
            sequence[3],
        ])
        .ok()?;
    let mut evidence: Vec<Option<ObservationEventWitness>> =
        std::iter::repeat_with(|| None).take(inputs.len()).collect();
    while let Some(row) = rows.next().ok()? {
        let sequence: u64 = row.get(0).ok()?;
        let index = inputs
            .iter()
            .position(|(event, _)| event.sequence == sequence)?;
        let bytes: Vec<u8> = row.get(1).ok()?;
        let missing = row.get(2).ok()?;
        let witness =
            super::observation_event::decode_witness(&bytes, missing, inputs[index].1).ok()?;
        evidence[index] = Some(witness);
    }
    evidence.into_iter().collect()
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

pub fn attempt_first_turn(
    connection: &Connection,
    conversation: &ConversationId,
    attempt: PreparedEvent<'_>,
    turn: PreparedEvent<'_>,
) -> Option<Arc<NativeObservationBatch>> {
    let mut evidence = stored_events(
        connection,
        &[witness_request(attempt), witness_request(turn)],
    )?
    .into_iter();
    batch(
        connection,
        conversation,
        Some((attempt.0.sequence, turn.0.sequence)),
        None,
        NativeObservationTransition::AttemptFirstTurn {
            attempt: Box::new(evidence.next()?),
            turn: Box::new(evidence.next()?),
        },
    )
}

/// One receipt for the ordered facts of the already atomic model-output write.
/// Each retained typed witness is authenticated against its final stored bytes.
#[allow(clippy::too_many_arguments)]
pub fn model_turn_settlement(
    connection: &Connection,
    conversation: &ConversationId,
    provider: PreparedEvent<'_>,
    canonical: (&RuntimeEventEnvelope, Arc<CanonicalObservationBatch>),
    boundary: Option<ModelTurnBoundaryEvents<'_>>,
    canonical_batch: Arc<CanonicalObservationBatch>,
    pending: Option<Arc<crate::PendingObservationReceipt>>,
) -> Option<Arc<NativeObservationBatch>> {
    let pending_unavailable =
        matches!(boundary, Some(ModelTurnBoundaryEvents::Adopted { .. })) && pending.is_none();
    let first = provider.0.sequence;
    let mut inputs = vec![witness_request(provider), (canonical.0, None)];
    let (last, execution) = match &boundary {
        Some(ModelTurnBoundaryEvents::PendingHooks { turn }) => {
            inputs.push(witness_request(*turn));
            (turn.0.sequence, None)
        }
        Some(ModelTurnBoundaryEvents::Completed { turn, attempt }) => {
            inputs.extend([witness_request(*turn), witness_request(*attempt)]);
            (
                attempt.0.sequence,
                attempt.1.and_then(|facts| facts.execution.as_ref()),
            )
        }
        Some(ModelTurnBoundaryEvents::Adopted { turn, adoption, .. }) => {
            inputs.extend([witness_request(*turn), (*adoption, None)]);
            (adoption.sequence, None)
        }
        None => (canonical.0.sequence, None),
    };
    let mut evidence = stored_events(connection, &inputs)?.into_iter();
    let provider = Box::new(evidence.next()?);
    let canonical_witness = Box::new(evidence.next()?);
    let mut summary = None;
    let boundary = match boundary {
        Some(ModelTurnBoundaryEvents::PendingHooks { .. }) => {
            Some(ModelTurnObservationBoundary::PendingHooks {
                turn: Box::new(evidence.next()?),
            })
        }
        Some(ModelTurnBoundaryEvents::Completed { .. }) => {
            let turn = Box::new(evidence.next()?);
            let attempt = evidence.next()?;
            summary = super::observation_execution::summary_at_sequence_prepared(
                connection,
                attempt.sequence,
                execution,
            )
            .ok()
            .flatten();
            Some(ModelTurnObservationBoundary::Completed {
                turn,
                attempt: Box::new(attempt),
            })
        }
        Some(ModelTurnBoundaryEvents::Adopted { canonical, .. }) => {
            Some(ModelTurnObservationBoundary::Adopted {
                turn: Box::new(evidence.next()?),
                adoption: Box::new(evidence.next()?),
                canonical,
            })
        }
        None => None,
    };
    let mut receipt = batch_with_summary(
        connection,
        conversation,
        Some((first, last)),
        Some(canonical_batch),
        NativeObservationTransition::ModelTurnSettlement {
            provider,
            canonical: canonical_witness,
            assistant: canonical.1,
            boundary,
        },
        summary,
        None,
    )?;
    let receipt_value = Arc::get_mut(&mut receipt)?;
    if pending.is_some() {
        receipt_value.pending = pending;
    }
    receipt_value.source_unavailable |= pending_unavailable;
    Some(receipt)
}

pub fn canonical(
    connection: &Connection,
    conversation: &ConversationId,
    event: &RuntimeEventEnvelope,
    canonical: Arc<CanonicalObservationBatch>,
) -> Option<Arc<NativeObservationBatch>> {
    let value = witness(connection, event)?;
    let transition = match event.event {
        rustx_types::events::types::RuntimeEvent::CompactionCompleted { .. } => {
            NativeObservationTransition::Compaction(value)
        }
        rustx_types::events::types::RuntimeEvent::InboundTurnAdopted { .. } => {
            NativeObservationTransition::Adoption(value)
        }
        _ => NativeObservationTransition::Single(value),
    };
    batch(
        connection,
        conversation,
        canonical.journal_range,
        Some(canonical),
        transition,
    )
}
pub fn request_start(
    connection: &Connection,
    conversation: &ConversationId,
    started: &RuntimeEventEnvelope,
    emissions: &[RuntimeEventEnvelope],
    canonical: Option<Arc<CanonicalObservationBatch>>,
    snapshot: &crate::model::snapshot::RequestSnapshot,
    sources: &[crate::StatusObservationSource],
) -> Option<Arc<NativeObservationBatch>> {
    let contributions = emissions
        .iter()
        .take(8)
        .map(|event| witness(connection, event))
        .collect::<Option<Vec<_>>>()?;
    batch(
        connection,
        conversation,
        Some((
            started.sequence,
            emissions
                .last()
                .map_or(started.sequence, |event| event.sequence),
        )),
        canonical,
        NativeObservationTransition::RequestStart {
            statuses: sources
                .iter()
                .filter_map(|source| {
                    let contribution = snapshot
                        .contributions
                        .get(usize::try_from(source.contribution_ordinal).ok()?)?;
                    let rustx_types::context::contribution::ContributionPresentation::AgentStatus(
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
            started: witness(connection, started)?,
            contributions,
            contribution_total: emissions.len() as u64,
        },
    )
}
#[must_use]
pub fn positive_status(
    status: &rustx_types::tools::types::ToolExecutionStatus,
) -> rustx_types::tools::types::ToolExecutionStatus {
    use rustx_types::tools::types::ToolExecutionStatus as Status;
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
pub fn tool_results(
    connection: &Connection,
    conversation: &ConversationId,
    events: &[RuntimeEventEnvelope],
    messages: &[rustx_types::message::types::MessageBlock],
    canonical: Arc<CanonicalObservationBatch>,
) -> Option<Arc<NativeObservationBatch>> {
    use rustx_types::observation::content::{
        CanonicalContentComponent, CanonicalContentLocator, ContentRepresentation, ContentSource,
    };
    let last = events.last()?;
    let first = events.first()?;
    let latest_assistant = events
        .iter()
        .filter_map(|event| event.tool_occurrence.as_ref())
        .map(|occurrence| occurrence.ledger_position)
        .max();
    let mut loaded_results = Vec::with_capacity(32);
    for (event, message) in events.iter().zip(messages) {
        let Some(occurrence) = event.tool_occurrence.as_ref() else {
            continue;
        };
        if occurrence.tool_ordinal >= 32 || Some(occurrence.ledger_position) != latest_assistant {
            continue;
        }
        let rustx_types::message::types::MessageBlock::Tool(tool) = message else {
            return None;
        };
        let result_ledger_position = crate::sqlite::content::canonical_position(
            connection,
            &CanonicalContentLocator::ByMessageId {
                message_id: tool.id.clone(),
            },
        )
        .ok()?;
        let source = ContentSource::CanonicalMessageBlock {
            locator: CanonicalContentLocator::ByLedgerPosition {
                position: result_ledger_position,
            },
            block_index: rustx_types::message::types::ContentBlockIndex::new(0),
            component: CanonicalContentComponent::MessageMetadata,
        };
        let metadata = crate::sqlite::content::descriptor(
            connection,
            conversation,
            &source,
            ContentRepresentation::CanonicalJsonV1,
        )
        .ok()
        .flatten()?;
        let bytes: Vec<u8> = connection
            .query_row(
                "SELECT header_json FROM conversation_entries WHERE message_ordinal=?1",
                [result_ledger_position],
                |row| row.get(0),
            )
            .ok()?;
        let header: crate::observation::MessageHeader = serde_json::from_slice(&bytes).ok()?;
        let result_header = super::observation_tools::result_header(&tool.result);
        loaded_results.push(NativeToolResultCommit {
            occurrence: occurrence.clone(),
            result_ledger_position,
            content_total: result_header.content_total,
            result_deferred: result_header.result_deferred,
            result: result_header.result,
            metadata,
            content: header.content,
        });
    }
    if loaded_results.len() > 32 {
        return None;
    }
    batch(
        connection,
        conversation,
        Some((first.sequence, last.sequence)),
        Some(canonical),
        NativeObservationTransition::ToolResults {
            loaded_results,
            tool_result_count: events.len() as u64,
        },
    )
}
pub fn workflow_terminal(
    connection: &Connection,
    conversation: &ConversationId,
    terminal: &RuntimeEventEnvelope,
    output: &RuntimeEventEnvelope,
) -> Option<Arc<NativeObservationBatch>> {
    batch(
        connection,
        conversation,
        Some((terminal.sequence, output.sequence)),
        None,
        NativeObservationTransition::WorkflowTerminal {
            terminal: Box::new(witness(connection, terminal)?),
            output: Box::new(witness(connection, output)?),
        },
    )
}

pub fn pending(
    connection: &Connection,
    conversation: &ConversationId,
    selected: Option<u64>,
    removed_sequence: Option<u64>,
    adopted: Option<(u64, u64)>,
) -> Option<Arc<crate::PendingObservationReceipt>> {
    use crate::observation::{HEADER_PAGE_MAX, PendingPosition};
    let read_cut = super::reading::cut(connection, conversation).ok()?;
    let read = |position| {
        super::observation::pending_page(
            connection,
            conversation,
            &read_cut,
            position,
            HEADER_PAGE_MAX,
        )
        .ok()
    };
    let mut page = read(PendingPosition::AfterSequence(0))?;
    let empty_lane = page.next_offset.is_none() && page.headers.iter().all(|header| {
        matches!(&header.message.display, Some(rustx_types::message::types::MessageBlock::User(message))
            if message.kind != rustx_types::message::types::InboundKind::QueuedMessage)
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
        super::observation::pending_page(
            connection,
            conversation,
            &read_cut,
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
        read_cut,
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
    use rustx_types::observation::content::{
        CanonicalContentComponent as Component, CanonicalContentLocator as Locator,
        ContentRepresentation as Rep, ContentSource,
    };
    snapshot.contributions.iter().enumerate().filter_map(|(ordinal, contribution)| {
        if !snapshot.request_context_ids.contains(&contribution.message_id) { return None; }
        contribution.presentation.as_ref()?;
        let position: u64 = connection.query_row_cached("SELECT message_ordinal FROM conversation_entries WHERE message_id=?1",[contribution.message_id.as_str()],|row|row.get(0)).ok()?;
        let locator = Locator::ByLedgerPosition {position};
        let reference = |locator: &Locator, component: Component, representation: Rep| crate::sqlite::content::descriptor(connection,conversation,&ContentSource::CanonicalMessageBlock {component,locator:locator.clone(),block_index:rustx_types::message::types::ContentBlockIndex::new(0)},representation).ok().flatten();
        let target = contribution.opportunities.fresh_inbound.as_ref().and_then(|fresh| connection.query_row("SELECT message_ordinal,CASE WHEN transcript_kind='message' THEN position END FROM conversation_entries WHERE message_id=?1",[fresh.target_message_id.as_str()],|row|Ok((row.get::<_,u64>(0)?,row.get::<_,Option<u64>>(1)?))).ok());
        let target_locator=target.map(|(position,_)|Locator::ByLedgerPosition {position});
        Some(crate::StatusObservationSource {
            contribution_ordinal:ordinal as u64,
            request_id:snapshot.request_id.clone(),
            rendered_ref:reference(&locator,Component::Payload,Rep::Utf8Text),
            target_metadata_ref:target_locator.as_ref().and_then(|target|reference(target,Component::MessageMetadata,Rep::CanonicalJsonV1)),
            locator,
            target_locator,
            target_transcript:target.and_then(|(_,cursor)|cursor.map(crate::TranscriptCursor::new)),
        })
    }).collect()
}

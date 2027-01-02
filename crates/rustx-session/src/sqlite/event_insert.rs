//! Write the immutable entry and move its session head in the same transaction.
use super::journal::Append;
use super::{
    Connection, MessageBlock, RuntimeEvent, RuntimeEventEnvelope, StoreError, TranscriptCursor,
    observation, observation_event, observation_turn, params,
};
use crate::sqlite::canonical::ledger::PendingMessage;
use crate::sqlite::statements::FixedStatements;

pub(super) struct Entry<'a> {
    pub append: Append<'a>,
    pub start: Option<u64>,
    pub position: u64,
    pub record: Option<String>,
    pub terminals: [Option<String>; 2],
    pub trace_total: u64,
    pub transcript_rank: u64,
}

#[allow(clippy::struct_excessive_bools)]
struct Row {
    source: Option<observation_event::SourceCapture>,
    prompt: Option<u64>,
    transcript: Option<TranscriptCursor>,
    transcript_header: Option<Vec<u8>>,
    trace_total: u64,
    trace_anchor_total: Option<u64>,
    available: bool,
}

pub(super) struct Inserted {
    pub transcript_cursor: Option<TranscriptCursor>,
    pub witness: Option<crate::observation::ObservationEventWitness>,
}

pub(super) fn append(
    transaction: &super::WriteTx<'_, '_>,
    event: &mut RuntimeEventEnvelope,
    entry: &Entry<'_>,
    tail: &mut super::journal::JournalTail,
) -> Result<Inserted, StoreError> {
    let json = super::encode(event, "runtime event")?;
    let mut row = prepare(transaction, event, entry, json.len())?;
    insert(transaction, event, &json, entry, &row)?;
    if let Append::Checkpoint(head) = entry.append {
        super::observation_projection::index_activation(
            transaction,
            head.candidate,
            head.fingerprint,
            head.activation,
        )?;
        if transaction.observed {
            row.source = observation_event::capture(transaction, event, None)?;
            row.available &= row.source.as_ref().is_some_and(|source| source.available);
        }
    }
    super::auxiliary::index_event_tx(transaction, event)?;
    #[cfg(any(test, feature = "test-hooks"))]
    WORK.with(|work| work.set(work.get() + 1));
    transaction.for_view(|view| {
        view.event(
            event,
            json.len(),
            row.trace_total,
            row.prompt,
            row.transcript_header.take(),
            row.source.as_ref().map(|record| &record.witness),
        );
    });
    Ok(finish(transaction, event, row, entry, tail))
}

pub(super) fn transcript_kind(event: &RuntimeEvent) -> Option<&'static str> {
    match event {
        RuntimeEvent::AttemptCancelled { .. }
        | RuntimeEvent::AttemptFailed { .. }
        | RuntimeEvent::AttemptTimedOut { .. }
        | RuntimeEvent::AttemptLimitExceeded { .. } => Some("attempt_terminal"),
        RuntimeEvent::InteractionRequested { .. } | RuntimeEvent::InteractionSettled { .. } => {
            Some("interaction_event")
        }
        RuntimeEvent::WorkflowDeliveryCommitted { .. } => Some("workflow_delivery"),
        RuntimeEvent::ConfigurationApplied { .. } => Some("configuration_event"),
        _ => None,
    }
}

fn prepare(
    transaction: &super::WriteTx<'_, '_>,
    event: &mut RuntimeEventEnvelope,
    entry: &Entry<'_>,
    event_bytes: usize,
) -> Result<Row, StoreError> {
    let message = entry.append.message();
    let transcript_kind = transcript_kind(&event.event);
    // Only these append paths carry an occurrence from the canonical message
    // in this transaction. Independent envelopes must resolve their own owner.
    event.tool_occurrence = match entry.append {
        Append::Message(message) => message.tool.clone(),
        Append::Tool => event.tool_occurrence.take(),
        Append::Finishing(owner, _) => matches!(
            event.event,
            RuntimeEvent::ToolExecutionProgress { .. }
                | RuntimeEvent::ToolExecutionCompleted { .. }
                | RuntimeEvent::ToolExecutionSettlementControlFailed { .. }
        )
        .then(|| owner.clone()),
        _ => observation::tool_occurrence_receipt(transaction, event)?,
    };
    let mut available = true;
    let transcript = transcript_kind.map(|_| TranscriptCursor::new(entry.position));
    // The paired request owns the trace anchor for a same-batch start.
    let (trace_total, trace_anchor_total) = if matches!(entry.append, Append::Tool)
        && matches!(event.event, RuntimeEvent::ToolExecutionStarted { .. })
        && event.tool_occurrence.is_some()
    {
        (entry.trace_total, None)
    } else {
        super::observation_statistics::next_trace_total(transaction, event, entry.trace_total)?
    };
    let pending = observation_event::PendingEvent {
        transcript_cursor: transcript,
        message,
    };
    let mut source = None;
    if !matches!(entry.append, Append::Checkpoint(_))
        && (transaction.observed || event_bytes > observation_event::INLINE_LIMIT)
    {
        source = observation_event::capture(transaction, event, Some(&pending))?;
        available &= source.as_ref().is_some_and(|source| source.available);
    }
    let prompt = match entry.append {
        Append::Adoption { prompt, .. } => prompt,
        _ => None,
    };
    let transcript_header = if let (Some(cursor), Some(kind)) = (transcript, transcript_kind) {
        let header = super::optional_display_value(
            observation::index::prepare_native_event_header(transaction, kind, event, cursor),
        )?;
        available &= header.is_some();
        header
    } else {
        None
    };
    Ok(Row {
        source,
        prompt,
        transcript,
        transcript_header,
        trace_total,
        trace_anchor_total,
        available,
    })
}

const INSERT_ENTRY:&str=concat!("INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,attempt_id,turn_id,record,event_timestamp,event_json,
        kind,oversized_attempt_bytes,
        observation_assistant_ledger,observation_tool_ledger,observation_tool_block,observation_tool_phase,
        observation_witness,
        observation_turn_anchor,observation_turn_ordinal,observation_turn_prompt,observation_unavailable,trace_anchor_total,
        id,context,at,transcript_kind,observation_identity_digest,todo_publication,head,transcript_rank,header_json,tool_result_json,header_journal,observation_tool_ordinal,branch_turn_rank,branch_excluded)
        VALUES(?1,?2,?3,?4,?5,CASE WHEN ?26 THEN json_remove(?6,'$.message.result')
                 WHEN ?31 IS NOT NULL THEN json_set(coalesce(?6,'{}'),'$.terminal_key',?30,'$.related_terminal_key',?31)
                 WHEN ?30 IS NOT NULL THEN json_set(coalesce(?6,'{}'),'$.terminal_key',?30)
                 ELSE ?6 END,?7,?27,?8,?9,?10,?11,?12,?13,?14,?16,
               CASE WHEN ?15 THEN coalesce((SELECT observation_turn_ordinal FROM entries
                 INDEXED BY entries_journal_observation_turn_ordinal_idx
                 WHERE conversation_id=rustx_conversation_row() AND observation_turn_ordinal IS NOT NULL
                 ORDER BY observation_turn_ordinal DESC LIMIT 1),
                 (SELECT record->>'$.seed.turns' FROM conversations WHERE rowid=rustx_conversation_row()),0)+1 END,
               CASE WHEN ?15 THEN (SELECT p.observation_turn_prompt FROM entries p INDEXED BY entries_journal_observation_turn_prompt_idx
                   WHERE p.conversation_id=rustx_conversation_row() AND p.attempt_key IS NULL AND p.observation_turn_prompt IS NOT NULL
                     AND p.wire_sequence>coalesce((SELECT last_closed_start FROM conversations WHERE rowid=rustx_conversation_row()),0)
                   ORDER BY p.wire_sequence LIMIT 1) ELSE ?17 END,?18,?19,
               ?20,?21,?22,?23,?24,?25,?28,
               ?35,?29,?32,?1+?33,?34,
               CASE WHEN ?16 IS NOT NULL AND ?23 IS NOT NULL AND NOT EXISTS(
                    SELECT 1 FROM entries p INDEXED BY entries_journal_observation_turn_anchor_idx
                    WHERE p.conversation_id=rustx_conversation_row() AND p.observation_turn_anchor=?16
                      AND p.branch_turn_rank IS NOT NULL)
                    THEN coalesce((SELECT max(branch_turn_rank) FROM entries
                    WHERE conversation_id=rustx_conversation_row() AND branch_turn_rank IS NOT NULL),0)+1 END,
               CASE WHEN ?23<>'message' AND (
                    ?23<>'attempt_terminal' OR NOT EXISTS(
                        SELECT 1 FROM entries WHERE conversation_id=rustx_conversation_row()
                        AND transcript_kind='message' AND message_ordinal IS NOT NULL)
                    OR EXISTS(SELECT 1 FROM entries a INDEXED BY entries_journal_attempt_kind_idx
                        WHERE a.conversation_id=rustx_conversation_row() AND a.attempt_key=rustx_attempt_key(?4)
                        AND a.wire_sequence IS NOT NULL AND a.event_kind_key=", journal_key!(assistant_message_committed), " AND a.event_message_id IS NOT NULL))
               THEN coalesce((SELECT branch_excluded FROM entries WHERE conversation_id=rustx_conversation_row()
                              AND branch_excluded IS NOT NULL ORDER BY id DESC LIMIT 1),0)+1 END)
        ON CONFLICT(conversation_id,message_id) WHERE message_id IS NOT NULL DO NOTHING
        ON CONFLICT(conversation_id,terminal_key) WHERE terminal_key IS NOT NULL DO NOTHING");

fn insert(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    json: &str,
    entry: &Entry<'_>,
    row: &Row,
) -> Result<(), StoreError> {
    let message = entry.append.message();
    let head = match entry.append {
        Append::Checkpoint(checkpoint) => Some(checkpoint.covered),
        _ => None,
    };
    let layout = message.and_then(|message| message.layout.as_ref());
    let witness = row
        .source
        .as_ref()
        .filter(|_| json.len() > observation_event::INLINE_LIMIT)
        .map(|source| observation_event::encode_witness(&source.witness))
        .transpose()?;
    let occurrence = event.tool_occurrence.as_ref();
    let phase = match event.event {
        RuntimeEvent::ToolCallRequested { .. } | RuntimeEvent::ToolExecutionStarted { .. } => {
            Some(1)
        }
        RuntimeEvent::ToolExecutionCompleted { .. } | RuntimeEvent::ToolExecutionFailed { .. } => {
            Some(2)
        }
        _ => None,
    };
    let kind = observation_event::native_kind(&event.event);
    let transcript_kind = match message {
        Some(message) => message.transcript.map(|_| "message"),
        None => transcript_kind(&event.event),
    };
    let opening =
        matches!(event.event, RuntimeEvent::AttemptStarted { .. }) && event.attempt_id.is_some();
    let large_owner = event
        .attempt_id
        .as_ref()
        .filter(|id| opening && id.as_str().len() > 512)
        .map(|id| super::observation_request_summary::serialized_bytes(&id.as_str()))
        .transpose()?;
    let anchor = match event.event {
        RuntimeEvent::AssistantMessageCommitted { .. }
        | RuntimeEvent::AttemptCompleted { .. }
        | RuntimeEvent::AttemptFailed { .. }
        | RuntimeEvent::AttemptCancelled { .. }
        | RuntimeEvent::AttemptTimedOut { .. }
        | RuntimeEvent::AttemptLimitExceeded { .. } => entry.start,
        _ => None,
    };
    let response = message
        .filter(|m| {
            matches!(m.message, MessageBlock::Assistant(_))
                && observation_turn::has_response(m.message)
        })
        .map(|m| m.ordinal);
    let identity = message.map(|entry| super::observation_membership::identity(entry.message.id()));
    #[cfg(any(test, feature = "test-hooks"))]
    let _probe = super::start_probe::for_event(event, super::AuxiliaryStartProbe::EntryInsert);
    let checkpoint = super::observation_statistics::checkpoint_record(
        connection,
        event,
        entry.record.as_deref(),
    )?;
    let record = checkpoint.as_deref().or(entry.record.as_deref());
    let [terminal_key, related_terminal_key] = &entry.terminals;
    let inserted = connection.execute_cached(
        INSERT_ENTRY,
        params![event.sequence,event.event_id.as_str(),event.conversation_id.as_str(),event.attempt_id.as_ref().map(rustx_identity::AttemptId::as_str),event.turn_id.as_ref().map(rustx_identity::TurnId::as_str),record,event.timestamp.to_rfc3339(),
            kind,large_owner,
            response,occurrence.map(|value|value.ledger_position),occurrence.map(|value|value.block_index.get()),occurrence.and(phase),
            witness,
            opening,anchor,row.prompt,!row.available,row.trace_anchor_total,
            entry.position, message.map_or(if head.is_some() {3} else {0}, |entry| entry.context),event.timestamp.timestamp_millis(),transcript_kind,identity.as_ref().map(<[u8; 32]>::as_slice),message.is_some_and(|entry|rustx_transcript::tools::todo::is_publication(entry.message)),message.is_some_and(PendingMessage::references_tool_result),json,head,layout.as_ref().map(|l|l.header.as_slice()).or(row.transcript_header.as_deref()),terminal_key,related_terminal_key,layout.and_then(|l|l.result.as_deref()),message.map_or(0,|m|m.release_offset),occurrence.map(|value|value.tool_ordinal),transcript_kind.map(|_|entry.transcript_rank)])
        .map_err(|error| {
            if matches!(&error, rusqlite::Error::SqliteFailure(_,Some(detail)) if detail.contains("entries_tool_result_idx")) {
                return StoreError::InvalidReference("canonical Tool occurrence already has a result".into());
            }
            if error.sqlite_error_code()==Some(rusqlite::ErrorCode::ConstraintViolation)
                && matches!(event.event,rustx_events::types::RuntimeEvent::AssistantMessageCommitted { .. })
                && super::journal::find_event_sequence(connection,event.event_id.as_str()).is_ok_and(|sequence| sequence.is_some()) {
                return super::storage("insert runtime event: duplicate event identity");
            }
            crate::sqlite::sqlite_error(&error,format!("insert Journal entry: {error}"))
        })?;
    if inserted == 0 {
        if let Some(key) = terminal_key {
            return Err(StoreError::TerminalViolation(format!(
                "lifecycle {key} is already terminal"
            )));
        }
        return Err(match message {
            Some(entry) => StoreError::DuplicateMessageId(entry.message.id().clone()),
            None => super::storage("Journal entry was not inserted"),
        });
    }
    Ok(())
}

fn finish(
    transaction: &super::WriteTx<'_, '_>,
    event: &RuntimeEventEnvelope,
    row: Row,
    entry: &Entry<'_>,
    tail: &mut super::journal::JournalTail,
) -> Inserted {
    let message = entry.append.message();
    tail.trace_total = row.trace_total;
    tail.display(
        row.transcript
            .or(message.and_then(|message| message.transcript)),
    );
    if let Some(message) = message {
        transaction.message(message, entry.position, event.timestamp.timestamp_millis());
        tail.surface_revision = message.ordinal;
    }
    let witness = row.source.map(|source| {
        let mut capture = source.witness;
        capture.source_unavailable |= !row.available;
        capture.entry_position = Some(entry.position);
        capture.trace_total = Some(row.trace_total);
        capture
    });
    transaction.record(event, witness.as_ref());
    Inserted {
        transcript_cursor: row.transcript,
        witness,
    }
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static WORK: std::cell::Cell<usize> = const {std::cell::Cell::new(0)}; }
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_work() -> usize {
    WORK.with(|work| work.replace(0))
}

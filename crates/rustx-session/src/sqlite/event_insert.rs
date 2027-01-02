//! Write the immutable entry and move its session head in the same transaction (Format 6).
use super::event_envelope;
use super::event_kind_key;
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
    let payload_json = event_envelope::encode_payload(&event.event)?;
    let envelope_bytes = super::encode(event, "runtime event")?.len();
    let mut row = prepare(transaction, event, entry, envelope_bytes)?;
    insert(
        transaction,
        event,
        &payload_json,
        envelope_bytes,
        entry,
        &row,
        tail,
    )?;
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
            envelope_bytes,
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

pub(super) fn message_role(message: &MessageBlock) -> i64 {
    match message {
        MessageBlock::User(_) => 1,
        MessageBlock::Assistant(_) => 2,
        MessageBlock::Tool(_) => 3,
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

const INSERT_ENTRY: &str = "INSERT INTO entries(
    id, context, kind, head, at, wire_sequence, kind_code, attempt_num, turn_num,
    message_ordinal, message_object, message_role, tool_result_position,
    header_journal, transcript_rank, ordinary_human, complete_input, todo_publication,
    oversized_attempt_bytes, observation_assistant_ledger,
    wire_conversation_id, event_id, attempt_id, turn_id, event_timestamp,
    message_id, producing_request_id, transcript_kind, input_text,
    observation_identity_digest, header_json, tool_result_json, observation_witness,
    record, event_json
) VALUES (
    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9,
    ?10, ?11, ?12, ?13,
    ?14, ?15, ?16, ?17, ?18,
    ?19, ?20,
    ?21, ?22, ?23, ?24, ?25,
    ?26, ?27, ?28, ?29,
    ?30, ?31, ?32, ?33,
    ?34, ?35
) ON CONFLICT(conversation_id, message_id) WHERE message_id IS NOT NULL DO NOTHING";

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn insert(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    payload_json: &str,
    envelope_bytes: usize,
    entry: &Entry<'_>,
    row: &Row,
    tail: &mut super::journal::JournalTail,
) -> Result<(), StoreError> {
    use rusqlite::OptionalExtension;

    let [terminal_key, related_terminal_key] = &entry.terminals;
    if let Some(key) = terminal_key {
        let taken: bool = connection
            .query_row_cached(
                "SELECT EXISTS(SELECT 1 FROM lifecycle_terminals WHERE conversation_id=rustx_conversation_row() AND terminal_key=?1)",
                [key.as_str()],
                |r| r.get(0),
            )
            .map_err(|error| super::sqlite_error(&error, format!("check lifecycle terminal: {error}")))?;
        if taken {
            return Err(StoreError::TerminalViolation(format!(
                "lifecycle {key} is already terminal"
            )));
        }
    }

    let message = entry.append.message();
    let head = match entry.append {
        Append::Checkpoint(checkpoint) => Some(checkpoint.covered),
        _ => None,
    };
    let layout = message.and_then(|message| message.layout.as_ref());
    let witness = row
        .source
        .as_ref()
        .filter(|_| envelope_bytes > observation_event::INLINE_LIMIT)
        .map(|source| observation_event::encode_witness(&source.witness))
        .transpose()?;
    let occurrence = event.tool_occurrence.as_ref();
    let phase = match event.event {
        RuntimeEvent::ToolCallRequested { .. } | RuntimeEvent::ToolExecutionStarted { .. } => {
            Some(1i64)
        }
        RuntimeEvent::ToolExecutionCompleted { .. } | RuntimeEvent::ToolExecutionFailed { .. } => {
            Some(2i64)
        }
        _ => None,
    };
    let kind = observation_event::native_kind(&event.event);
    let kind_code = event_kind_key::code_for_event(&event.event);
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
    let stripped_record = if message.is_some_and(PendingMessage::references_tool_result)
        && let Some(raw) = record
    {
        Some(super::canonical::ledger::strip_message_result(raw)?)
    } else {
        None
    };
    let record = stripped_record.as_deref().or(record);

    let seq = super::seq_to_i64(event.sequence)?;
    let wire_conv =
        event_envelope::wire_conversation_override(&tail.conversation_key, &event.conversation_id);
    let event_id_override = event_envelope::validate_event_id_override(
        event.conversation_id.as_str(),
        event.sequence,
        &event.event_id,
    )?;
    let (attempt_num, attempt_raw) =
        event_envelope::parse_attempt_key(event.conversation_id.as_str(), event.attempt_id.as_ref());
    let (turn_num, turn_raw) = event_envelope::parse_turn_key(event.turn_id.as_ref());
    let msg_ordinal = message.map(|m| m.ordinal);
    let msg_id = message.map(|m| m.message.id().as_str());
    let msg_object = i64::from(message.is_some());
    let msg_role = message.map(|m| message_role(m.message));
    let tool_result_pos = message.and_then(PendingMessage::tool_result_position);
    let producing_req = message.and_then(PendingMessage::producing_request_id);
    let (ordinary_human, complete_input, input_text, activity_max) = message
        .map_or((false, None, None, None), PendingMessage::human_fields);
    let todo_pub = message.is_some_and(|m| rustx_transcript::tools::todo::is_publication(m.message));
    let header_journal = seq + message.map_or(0, |m| {
        i64::try_from(m.release_offset).expect("release offset fits i64")
    });

    let inserted = connection
        .execute_cached(
            INSERT_ENTRY,
            params![
                entry.position,
                message.map_or(if head.is_some() { 3 } else { 0 }, |m| m.context),
                kind,
                head,
                event.timestamp.timestamp_millis(),
                seq,
                kind_code,
                attempt_num,
                turn_num,
                msg_ordinal,
                msg_object,
                msg_role,
                tool_result_pos,
                header_journal,
                transcript_kind.map(|_| entry.transcript_rank),
                ordinary_human,
                complete_input,
                todo_pub,
                large_owner,
                response,
                wire_conv,
                event_id_override,
                attempt_raw,
                turn_raw,
                event.timestamp.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
                msg_id,
                producing_req,
                transcript_kind,
                input_text,
                identity.as_ref().map(<[u8; 32]>::as_slice),
                layout.as_ref().map(|l| l.header.as_slice()).or(row.transcript_header.as_deref()),
                layout.and_then(|l| l.result.as_deref()),
                witness,
                record,
                payload_json,
            ],
        )
        .map_err(|error| {
            if error.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation)
                && matches!(event.event, RuntimeEvent::AssistantMessageCommitted { .. })
                && super::journal::find_event_sequence(connection, event.event_id.as_str())
                    .is_ok_and(|sequence| sequence.is_some())
            {
                return super::storage("insert runtime event: duplicate event identity");
            }
            crate::sqlite::sqlite_error(&error, format!("insert Journal entry: {error}"))
        })?;
    if inserted == 0 {
        return Err(match message {
            Some(entry) => StoreError::DuplicateMessageId(entry.message.id().clone()),
            None => super::storage("Journal entry was not inserted"),
        });
    }

    if let Some(alias) = event_id_override {
        connection
            .execute_cached(
                "INSERT INTO event_aliases(conversation_id,event_id,wire_sequence)
                 VALUES(rustx_conversation_row(),?1,?2)",
                params![alias, seq],
            )
            .map_err(|error| super::sqlite_error(&error, format!("insert event alias: {error}")))?;
    }
    if let Some(key) = terminal_key {
        connection
            .execute_cached(
                "INSERT INTO lifecycle_terminals(conversation_id,terminal_key,related_key,wire_sequence)
                 VALUES(rustx_conversation_row(),?1,?2,?3)",
                params![key, related_terminal_key, seq],
            )
            .map_err(|error| match error.sqlite_error_code() {
                Some(rusqlite::ErrorCode::ConstraintViolation) => {
                    StoreError::TerminalViolation(format!("lifecycle {key} is already terminal"))
                }
                _ => super::sqlite_error(&error, format!("insert lifecycle terminal: {error}")),
            })?;
    }
    let prompt_for_row = if opening {
        let pending_prompt: Option<u64> = connection
            .query_row_cached(
                "SELECT prompt_ordinal FROM turn_prompts
                 WHERE conversation_id=rustx_conversation_row() AND attempt_key='' AND wire_sequence>?1
                 ORDER BY wire_sequence LIMIT 1",
                [tail.last_closed_start],
                |r| r.get(0),
            )
            .optional()
            .map_err(|error| super::sqlite_error(&error, format!("read pending prompt: {error}")))?;
        tail.turn_ordinal += 1;
        connection
            .execute_cached(
                "INSERT INTO turns(conversation_id,turn_ordinal,attempt_num,attempt_id,start_seq,entry_id)
                 VALUES(rustx_conversation_row(),?1,?2,?3,?4,?5)",
                params![tail.turn_ordinal, attempt_num, attempt_raw, seq, entry.position],
            )
            .map_err(|error| super::sqlite_error(&error, format!("insert turn: {error}")))?;
        pending_prompt
    } else {
        row.prompt
    };
    event_envelope::index_event_side_tables(
        connection,
        event,
        kind_code,
        seq,
        attempt_num,
        attempt_raw,
        turn_num,
        turn_raw,
        prompt_for_row,
    )?;
    if let (Some(occ), Some(tool_phase)) = (occurrence, phase) {
        connection
            .execute_cached(
                "INSERT INTO tool_events(conversation_id,ledger,block_index,phase,wire_sequence,ordinal)
                 VALUES(rustx_conversation_row(),?1,?2,?3,?4,?5)",
                params![occ.ledger_position, occ.block_index.get(), tool_phase, seq, occ.tool_ordinal],
            )
            .map_err(|error| super::sqlite_error(&error, format!("insert tool_events: {error}")))?;
    }
    if let Some(start_seq) = anchor {
        let branch_rank = if transcript_kind.is_some() {
            let exists: bool = connection
                .query_row_cached(
                    "SELECT EXISTS(SELECT 1 FROM turn_anchors WHERE conversation_id=rustx_conversation_row() AND start_seq=?1 AND branch_turn_rank IS NOT NULL)",
                    [start_seq],
                    |r| r.get(0),
                )
                .map_err(|error| super::sqlite_error(&error, format!("check branch turn rank: {error}")))?;
            if exists {
                None
            } else {
                tail.branch_turn_rank += 1;
                Some(tail.branch_turn_rank)
            }
        } else {
            None
        };
        connection
            .execute_cached(
                "INSERT INTO turn_anchors(conversation_id,start_seq,wire_sequence,entry_id,kind_code,assistant_ledger,branch_turn_rank)
                 VALUES(rustx_conversation_row(),?1,?2,?3,?4,?5,?6)",
                params![start_seq, seq, entry.position, kind_code, response, branch_rank],
            )
            .map_err(|error| super::sqlite_error(&error, format!("insert turn_anchors: {error}")))?;
    }
    if let Some(tk) = transcript_kind
        && tk != "message"
    {
        let exclude = if tk == "attempt_terminal" {
            let has_visible_msg: bool = connection
                .query_row_cached(
                    "SELECT EXISTS(SELECT 1 FROM entries INDEXED BY entries_transcript_position_idx WHERE conversation_id=rustx_conversation_row() AND transcript_kind='message' LIMIT 1)",
                    [],
                    |r| r.get(0),
                )
                .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
            if !has_visible_msg {
                true
            } else if let Some(num) = attempt_num {
                connection
                    .query_row_cached(
                        concat!(
                            "SELECT EXISTS(SELECT 1 FROM entries INDEXED BY entries_attempt_seq
                             WHERE conversation_id=rustx_conversation_row() AND attempt_num=?1
                               AND kind_code=", journal_key!(assistant_message_committed), " AND message_id IS NOT NULL)"
                        ),
                        [num],
                        |r| r.get(0),
                    )
                    .map_err(|error| super::sqlite_error(&error, error.to_string()))?
            } else if let Some(raw) = attempt_raw {
                connection
                    .query_row_cached(
                        concat!(
                            "SELECT EXISTS(SELECT 1 FROM event_refs r
                             CROSS JOIN entries e INDEXED BY entries_wire
                               ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence
                             WHERE r.conversation_id=rustx_conversation_row()
                               AND r.scope_kind=", 16, " AND r.ref_key=?1
                               AND r.kind_code=", journal_key!(assistant_message_committed), " AND e.message_id IS NOT NULL)"
                        ),
                        [raw],
                        |r| r.get(0),
                    )
                    .map_err(|error| super::sqlite_error(&error, error.to_string()))?
            } else {
                false
            }
        } else {
            true
        };
        if exclude {
            tail.branch_excluded += 1;
            connection
                .execute_cached(
                    "INSERT INTO branch_marks(conversation_id,entry_id,branch_excluded)
                     VALUES(rustx_conversation_row(),?1,?2)",
                    params![entry.position, tail.branch_excluded],
                )
                .map_err(|error| super::sqlite_error(&error, format!("insert branch_marks: {error}")))?;
        } else if tk == "attempt_terminal" {
            connection
                .execute_cached(
                    "INSERT INTO branch_terminals(conversation_id,entry_id,transcript_kind,wire_sequence)
                     VALUES(rustx_conversation_row(),?1,?2,?3)",
                    params![entry.position, tk, seq],
                )
                .map_err(|error| super::sqlite_error(&error, format!("insert branch_terminals: {error}")))?;
        }
    }
    if !row.available {
        connection
            .execute_cached(
                "INSERT INTO unavailable_observations(conversation_id,wire_sequence)
                 VALUES(rustx_conversation_row(),?1)",
                [seq],
            )
            .map_err(|error| super::sqlite_error(&error, format!("insert unavailable_observations: {error}")))?;
    }
    if let Some(total) = row.trace_anchor_total {
        connection
            .execute_cached(
                "INSERT INTO trace_anchors(conversation_id,wire_sequence,total)
                 VALUES(rustx_conversation_row(),?1,?2)",
                params![seq, total],
            )
            .map_err(|error| super::sqlite_error(&error, format!("insert trace_anchors: {error}")))?;
    }
    if let Some(message) = message {
        insert_message_side_tables(
            connection,
            message,
            entry.position,
            ordinary_human,
            complete_input,
            activity_max,
            todo_pub,
        )?;
    }
    if let Append::Checkpoint(checkpoint_head) = entry.append {
        connection
            .execute_cached(
                "INSERT INTO checkpoints(conversation_id,activation,entry_id,checkpoint_id,ledger_frontier)
                 VALUES(rustx_conversation_row(),?1,?2,?3,?4)",
                params![
                    checkpoint_head.activation.activation.0,
                    entry.position,
                    checkpoint_head.activation.checkpoint_id.as_str(),
                    checkpoint_head.activation.ledger.0,
                ],
            )
            .map_err(|error| super::sqlite_error(&error, format!("insert checkpoints: {error}")))?;
    }
    Ok(())
}

pub(super) fn insert_message_side_tables(
    connection: &Connection,
    message: &PendingMessage<'_>,
    entry_id: u64,
    ordinary_human: bool,
    complete_input: Option<bool>,
    activity_max: Option<(i64, u32)>,
    todo_pub: bool,
) -> Result<(), StoreError> {
    if ordinary_human || complete_input.is_some() || activity_max.is_some() {
        connection
            .execute_cached(
                "INSERT INTO human_marks(conversation_id,message_ordinal,ordinary_human,complete_input,activity_max_seconds,activity_max_nanos)
                 VALUES(rustx_conversation_row(),?1,?2,?3,?4,?5)",
                params![
                    message.ordinal,
                    ordinary_human,
                    complete_input,
                    activity_max.map(|v| v.0),
                    activity_max.map(|v| v.1)
                ],
            )
            .map_err(|error| super::sqlite_error(&error, format!("insert human_marks: {error}")))?;
    }
    if todo_pub {
        connection
            .execute_cached(
                "INSERT INTO todo_marks(conversation_id,message_ordinal)
                 VALUES(rustx_conversation_row(),?1)",
                [message.ordinal],
            )
            .map_err(|error| super::sqlite_error(&error, format!("insert todo_marks: {error}")))?;
    }
    if message.has_code_mode_store() {
        connection
            .execute_cached(
                "INSERT INTO code_mode_stores(conversation_id,message_ordinal)
                 VALUES(rustx_conversation_row(),?1)",
                [message.ordinal],
            )
            .map_err(|error| super::sqlite_error(&error, format!("insert code_mode_stores: {error}")))?;
    }
    match message.message {
        MessageBlock::Assistant(assistant) if !assistant.aborted => {
            for (_, call) in super::canonical::tools::calls(assistant) {
                connection
                    .execute_cached(
                        "INSERT INTO tool_owners(conversation_id,call_id,message_ordinal,message_id)
                         VALUES(rustx_conversation_row(),?1,?2,?3)",
                        params![call.id.as_str(), message.ordinal, assistant.id.as_str()],
                    )
                    .map_err(|error| super::sqlite_error(&error, format!("insert tool_owners: {error}")))?;
            }
        }
        MessageBlock::Tool(tool) => {
            connection
                .execute_cached(
                    "INSERT INTO tool_results(conversation_id,assistant_message_id,block_index,entry_id)
                     VALUES(rustx_conversation_row(),?1,?2,?3)",
                    params![
                        tool.occurrence.assistant_message_id.as_str(),
                        tool.occurrence.block_index.get(),
                        entry_id
                    ],
                )
                .map_err(|error| match error.sqlite_error_code() {
                    Some(rusqlite::ErrorCode::ConstraintViolation) => {
                        StoreError::InvalidReference("canonical Tool occurrence already has a result".into())
                    }
                    _ => super::sqlite_error(&error, format!("insert tool_results: {error}")),
                })?;
        }
        _ => {}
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

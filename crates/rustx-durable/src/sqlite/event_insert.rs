//! One native row, with independently prepared optional domains. A rejected
//! compound INSERT rolls back all preparation before native-first isolation.
use super::{
    Connection, ConversationId, ConversationStoreError, MessageBlock, RuntimeEvent,
    RuntimeEventEnvelope, Transaction, TranscriptCursor, append_facts, observation,
    observation_event, observation_execution, observation_members, observation_receipt,
    observation_turn, params,
};
use crate::sqlite::canonical::ledger::PendingMessage;
use crate::sqlite::statements::FixedStatements;
use rustx_types::events::types::EphemeralObservation;

/// Only the schema seen at connection installation may bypass a schema scan.
/// Never seat a later cookie: a savepoint rollback followed by different DDL
/// can reuse that later version number. Main and TEMP are checked inside the
/// caller's pinned transaction, so external DDL cannot race the proof.
pub struct Guard {
    installed: Option<(i64, i64)>,
}
impl Guard {
    #[must_use]
    #[cfg(test)]
    pub fn uninstalled() -> Self {
        Self { installed: None }
    }
    pub fn new(connection: &Connection) -> Self {
        let installed = connection
            .unchecked_transaction()
            .ok()
            .and_then(|transaction| {
                let installed = no_custom_triggers(&transaction)
                    .ok()
                    .filter(|clean| *clean)
                    .and_then(|_| schema_versions(&transaction).ok());
                transaction.commit().ok().and(installed)
            });
        Self { installed }
    }
    pub fn can_prepare(&self, connection: &Connection) -> Result<bool, ConversationStoreError> {
        if let Some(installed) = self.installed {
            match schema_versions(connection) {
                Ok(current) if current == installed => return Ok(true),
                Err(
                    error @ (ConversationStoreError::OperationCancelled
                    | ConversationStoreError::TransactionInvalid(_)),
                ) => return Err(error),
                _ => {}
            }
        }
        match no_custom_triggers(connection) {
            Ok(available) => Ok(available),
            Err(
                error @ (ConversationStoreError::OperationCancelled
                | ConversationStoreError::TransactionInvalid(_)),
            ) => Err(error),
            Err(_) => Ok(false),
        }
    }
}
fn schema_versions(connection: &Connection) -> Result<(i64, i64), ConversationStoreError> {
    let read = |sql| {
        connection
            .query_row_cached(sql, [], |row| row.get(0))
            .map_err(|error| super::sqlite_error(&error, error.to_string()))
    };
    Ok((
        read("PRAGMA main.schema_version")?,
        read("PRAGMA temp.schema_version")?,
    ))
}

/// Triggers can observe or change intermediate native/derived rows. Preserve
/// those SQL programs' ordering, including TEMP triggers and dynamic DDL.
fn no_custom_triggers(connection: &Connection) -> Result<bool, ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    GUARD_SCANS.with(|count| count.set(count.get() + 1));
    connection.query_row_cached(
        "SELECT NOT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE type='trigger') AND NOT EXISTS(SELECT 1 FROM temp.sqlite_schema WHERE type='trigger')",
        [], |row| row.get(0),
    ).map_err(|error|super::sqlite_error(&error,error.to_string()))
}

pub struct Entry<'a> {
    pub position: u64,
    pub message: Option<&'a PendingMessage<'a>>,
    pub record: Option<String>,
    pub head: Option<u64>,
    pub recovery: Option<Vec<u8>>,
    pub trace_total: u64,
}

#[allow(clippy::struct_excessive_bools)] // Independent domain availability and two fixed native owner preparations.
struct Row {
    members: Option<observation_members::Captured>,
    execution: Option<observation_execution::Captured>,
    source: Option<observation_event::SourceCapture>,
    turn: Option<observation_turn::Prepared>,
    transcript: Option<TranscriptCursor>,
    transcript_header: Option<Vec<u8>>,
    trace_total: u64,
    trace_anchor_total: Option<u64>,
    available: bool,
}

pub struct Inserted {
    pub transcript_cursor: Option<TranscriptCursor>,
    pub facts: append_facts::Facts,
}

#[allow(clippy::too_many_arguments)] // Fixed native append plus its request/publication owner proof.
pub fn prepared(
    guard: &Guard,
    transaction: &Transaction<'_>,
    conversation: &ConversationId,
    event: &mut RuntimeEventEnvelope,
    json: &str,
    prepare_observation: bool,
    entry: &Entry<'_>,
    previous_members: Option<&observation_members::Captured>,
) -> Result<Option<Inserted>, ConversationStoreError> {
    if transaction.is_autocommit() {
        return Err(ConversationStoreError::TransactionInvalid(
            "native prepared event lost its owning transaction".into(),
        ));
    }
    // Auxiliary lifecycle indexing and configuration transcript capture retain
    // main's native-first order. Agent turns keep the prepared single INSERT.
    if event.event.is_auxiliary_model_request()
        || matches!(
            event.event,
            RuntimeEvent::AuxiliaryCallStarted { .. }
                | RuntimeEvent::AuxiliaryCallSettled { .. }
                | RuntimeEvent::AuxiliaryRetryScheduled { .. }
                | RuntimeEvent::ConfigurationApplied { .. }
        )
    {
        return Ok(None);
    }
    if !guard.can_prepare(transaction)? {
        return Ok(None);
    }
    let row = match prepare(transaction, event, entry, previous_members) {
        Ok(row) => row,
        Err(
            error @ (ConversationStoreError::OperationCancelled
            | ConversationStoreError::TransactionInvalid(_)),
        ) => return Err(error),
        Err(error) => {
            if transaction.is_autocommit() {
                return Err(ConversationStoreError::TransactionInvalid(
                    error.to_string(),
                ));
            }
            return Ok(None);
        }
    };
    if let Err(error) = insert(transaction, event, json, entry, Some(&row)) {
        if matches!(
            error,
            ConversationStoreError::OperationCancelled
                | ConversationStoreError::TransactionInvalid(_)
        ) {
            return Err(error);
        }
        if transaction.is_autocommit() {
            return Err(ConversationStoreError::TransactionInvalid(
                error.to_string(),
            ));
        }
        #[cfg(any(test, feature = "test-hooks"))]
        WORK.with(|work| {
            let (ok, isolated) = work.get();
            work.set((ok, isolated + 1));
        });
        return Ok(None);
    }
    super::auxiliary::index_event_tx(transaction, event)?;
    #[cfg(any(test, feature = "test-hooks"))]
    WORK.with(|work| {
        let (ok, isolated) = work.get();
        work.set((ok + 1, isolated));
    });
    finish(
        transaction,
        conversation,
        event,
        row,
        prepare_observation,
        entry,
    )
    .map(Some)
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
        RuntimeEvent::ConfigurationApplied { .. } => Some("configuration_event"),
        _ => None,
    }
}

fn prepare(
    transaction: &Transaction<'_>,
    event: &mut RuntimeEventEnvelope,
    entry: &Entry<'_>,
    previous_members: Option<&observation_members::Captured>,
) -> Result<Row, ConversationStoreError> {
    let message = entry.message;
    let transcript_kind = transcript_kind(&event.event);
    event.tool_occurrence = match message.map(|entry| entry.message) {
        Some(MessageBlock::Tool(tool)) => {
            observation::committed_tool_occurrence(transaction, &tool.occurrence)?
        }
        _ => observation::tool_occurrence_receipt(transaction, event)?,
    };
    let required = observation_members::requires_members(event);
    let members = super::optional_display_value(observation_members::prepare_event(
        transaction,
        event,
        previous_members,
        message,
    ))?
    .flatten();
    let mut available = !required || members.is_some();
    let execution =
        super::optional_display_value(observation_execution::prepare_terminal(transaction, event))?
            .flatten();
    let transcript = transcript_kind.map(|_| TranscriptCursor::new(entry.position));
    let (trace_total, trace_anchor_total) =
        super::observation_statistics::next_trace_total(transaction, event, entry.trace_total)?;
    let pending = append_facts::PendingEvent {
        execution: execution.as_ref(),
        transcript_cursor: transcript,
        message,
        trace_total,
    };
    let source = observation_event::prepare_pending(transaction, event, &pending)?;
    available &= source.as_ref().is_some_and(|source| source.available);
    let turn_required = observation_turn::required(event)
        || matches!(event.event, RuntimeEvent::InboundTurnAdopted { .. });
    let turn = turn_required
        .then(|| {
            // Pending Turn preparation has no SQL writes; even the adoption
            // prompt is returned for the same final INSERT.
            super::optional_display_value(observation_turn::prepare(
                transaction,
                event,
                Some(&pending),
            ))
        })
        .transpose()?
        .flatten();
    available &= !turn_required || turn.is_some();
    let transcript_header = if let (Some(cursor), Some(kind)) = (transcript, transcript_kind) {
        let header =
            super::optional_display_value(observation::index::prepare_native_event_header(
                transaction,
                kind,
                event,
                cursor,
                members.as_ref(),
                pending.execution,
            ))?;
        available &= header.is_some();
        header
    } else {
        None
    };
    Ok(Row {
        members,
        execution,
        source,
        turn,
        transcript,
        transcript_header,
        trace_total,
        trace_anchor_total,
        available,
    })
}

pub(super) fn insert_native(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    json: &str,
    entry: &Entry<'_>,
) -> Result<(), ConversationStoreError> {
    insert(connection, event, json, entry, None)
}

fn insert(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    json: &str,
    entry: &Entry<'_>,
    row: Option<&Row>,
) -> Result<(), ConversationStoreError> {
    let source = row.and_then(|row| row.source.as_ref());
    let turn = row.and_then(|row| row.turn.as_ref());
    let occurrence = row.and(event.tool_occurrence.as_ref());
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
    let message = entry.message;
    let transcript_kind = match message {
        Some(message) => message.transcript.map(|_| "message"),
        None => transcript_kind(&event.event),
    };
    let assistant_ledger = row
        .and(message)
        .filter(|entry| matches!(entry.message, MessageBlock::Assistant(_)))
        .map(|entry| entry.ordinal);
    let identity = message.map(|entry| super::observation_membership::identity(entry.message.id()));
    #[cfg(any(test, feature = "test-hooks"))]
    let _probe = row
        .map(|_| super::start_probe::for_event(event, super::AuxiliaryStartProbe::ObservationJson));
    let checkpoint = super::observation_statistics::checkpoint_record(
        connection,
        event,
        entry.record.as_deref(),
    )?;
    let record = checkpoint.as_deref().or(entry.record.as_deref());
    let mut terminal_keys = super::journal::terminal_keys(event);
    let terminal_key = terminal_keys.next();
    let related_terminal_key = terminal_keys.next();
    debug_assert!(terminal_keys.next().is_none());
    connection.execute_cached(
        "INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,attempt_id,turn_id,record,event_timestamp,event_json,
        observation_kind,observation_turn_required,
        observation_assistant_ledger,observation_tool_ledger,observation_tool_block,observation_tool_phase,
        observation_witness,
        observation_turn_header,observation_turn_anchor,observation_turn_ordinal,observation_turn_prompt,observation_turn_prompt_positive,observation_unavailable,event_json_digest,trace_anchor_total,
        id,context,kind,at,transcript_kind,observation_identity_digest,native_todo,todo_publication,head,transcript_rank,header_json)
        VALUES(?1,?2,?3,?4,?5,CASE WHEN ?31 THEN json_remove(?6,'$.message.result')
                 WHEN ?36 IS NOT NULL THEN json_set(coalesce(?6,'{}'),'$.terminal_key',?35,'$.related_terminal_key',?36)
                 WHEN ?35 IS NOT NULL THEN json_set(coalesce(?6,'{}'),'$.terminal_key',?35)
                 ELSE ?6 END,?7,?32,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,
               ?23,?24,?25,?26,?27,?28,?29,?30,?33,
               CASE WHEN ?27 IS NOT NULL THEN coalesce((SELECT transcript_rank FROM conversation_entries WHERE transcript_kind IS NOT NULL ORDER BY position DESC LIMIT 1),0)+1 END,?34)",
        params![event.sequence,event.event_id.as_str(),event.conversation_id.as_str(),event.attempt_id.as_ref().map(ToString::to_string),event.turn_id.as_ref().map(ToString::to_string),record,event.timestamp.to_rfc3339(),
            kind,observation_turn::required(event),
            assistant_ledger,occurrence.map(|value|value.ledger_position),occurrence.map(|value|value.block_index.get()),occurrence.and(phase),
            source.map(|value|&value.witness.bytes),
            turn.and_then(|value|value.header.as_ref()),turn.and_then(|value|value.anchor),turn.and_then(|value|value.ordinal),turn.and_then(|value|value.prompt.as_ref()),turn.and_then(|value|value.prompt.as_ref()).is_some_and(|bytes|!bytes.is_empty()),!row.is_some_and(|row|row.available),super::observation_event::event_digest(json),row.and_then(|row|row.trace_anchor_total),
            entry.position, message.map_or(if entry.head.is_some() {3} else {0}, |entry| entry.context),if message.is_some(){"message"}else{kind},event.timestamp.timestamp_millis(),transcript_kind,identity.as_ref().map(<[u8; 32]>::as_slice),message.is_some_and(|entry|super::observation_state::todo_value(entry.message).is_some()),message.is_some_and(|entry|rustx_types::tools::todo::is_publication(entry.message)),message.is_some_and(PendingMessage::references_tool_result),json,entry.head,row.and_then(|row|row.transcript_header.as_deref()),terminal_key,related_terminal_key])
        .map_err(|error|crate::sqlite::sqlite_error(&error,format!("insert Journal entry: {error}")))?;
    Ok(())
}

fn finish(
    transaction: &Transaction<'_>,
    conversation: &ConversationId,
    event: &mut RuntimeEventEnvelope,
    row: Row,
    prepare_observation: bool,
    entry: &Entry<'_>,
) -> Result<Inserted, ConversationStoreError> {
    super::recovery_frontier::advance(
        transaction,
        conversation,
        event,
        super::recovery_frontier::Advance::Prepared {
            recovery: entry.recovery.as_deref(),
            trace_total: row.trace_total,
            transcript: row
                .transcript
                .or(entry.message.and_then(|message| message.transcript)),
        },
    )?;
    let witness = row.source.map(|source| source.witness);
    let execution = row.execution;
    event.observation = prepare_observation
        .then(|| {
            observation_receipt::single_inserted(
                transaction,
                conversation,
                witness.as_ref()?,
                !row.available,
                execution.as_ref(),
                row.trace_total,
            )
        })
        .flatten()
        .map(EphemeralObservation::new);
    Ok(Inserted {
        transcript_cursor: row.transcript,
        facts: append_facts::Facts {
            witness,
            execution,
            members: row.members,
        },
    })
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static WORK: std::cell::Cell<(usize,usize)> = const {std::cell::Cell::new((0,0))}; }
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_work() -> (usize, usize) {
    WORK.with(|work| work.replace((0, 0)))
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static GUARD_SCANS: std::cell::Cell<usize> = const {std::cell::Cell::new(0)}; }
#[cfg(test)]
mod guard_tests;

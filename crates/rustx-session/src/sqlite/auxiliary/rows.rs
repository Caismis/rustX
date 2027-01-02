use super::super::{journal::find_event_sequence, sqlite_error};

use super::{
    AUXILIARY_TERMINAL_ENVELOPE_ENCODED_MAX, AuxiliaryCallId, AuxiliaryCallOutcome,
    AuxiliaryRequestTerminal, Connection, ConversationId, ModelRequestOwner, OptionalExtension,
    RequestId, RuntimeEvent, RuntimeEventEnvelope, StoreError, Transaction, call_settled_event_id,
    call_started_event_id, decode, request_started_event_id, request_terminal_event_id, seq_to_i64,
    storage, terminal_kind, validate_terminal_envelope_shape,
};

#[derive(Debug)]
pub struct CallRow {
    pub started_sequence: u64,
    pub settled_sequence: Option<u64>,
    pub outcome: Option<AuxiliaryCallOutcome>,
}

pub fn call_row_tx(
    transaction: &Transaction<'_>,
    call_id: &AuxiliaryCallId,
) -> Result<Option<CallRow>, StoreError> {
    call_row_query(transaction, call_id)
}

pub fn call_row_query(
    connection: &Connection,
    call_id: &AuxiliaryCallId,
) -> Result<Option<CallRow>, StoreError> {
    let Some(started_sequence) = event_sequence(connection, &call_started_event_id(call_id))?
    else {
        return Ok(None);
    };
    let settled_sequence = event_sequence(connection, &call_settled_event_id(call_id))?;
    let outcome = settled_sequence
        .map(|sequence| {
            let settled = event_at_connection(connection, sequence)?;
            match settled.map(|event| event.event) {
                Some(RuntimeEvent::AuxiliaryCallSettled {
                    call_id: owner,
                    outcome,
                    ..
                }) if owner == *call_id => Ok(outcome),
                _ => Err(storage(
                    "auxiliary Call settlement disagrees with its event id",
                )),
            }
        })
        .transpose()?;
    Ok(Some(CallRow {
        started_sequence,
        settled_sequence,
        outcome,
    }))
}

pub fn event_sequence(
    connection: &Connection,
    event_id: &super::EventId,
) -> Result<Option<u64>, StoreError> {
    find_event_sequence(connection, event_id.as_str())
}

pub const CALL_TASK: &str = "auxiliary_call";

#[derive(Debug, serde::Deserialize, serde::Serialize)]
pub struct CallTask {
    pub invocation: Option<rustx_model::auxiliary::AuxiliaryInvocationIdentity>,
    pub requests: Vec<RequestId>,
    pub title_source: Option<super::MessageId>,
}

pub fn read_call_task(
    connection: &Connection,
    conversation: &ConversationId,
    call_id: &AuxiliaryCallId,
) -> Result<Option<CallTask>, StoreError> {
    crate::records::tasks::read_task(connection, conversation, CALL_TASK, call_id.as_str())?
        .map(|row| decode(&row.record, "auxiliary Call task"))
        .transpose()
}

pub fn write_call_task(
    connection: &Connection,
    conversation: &ConversationId,
    call_id: &AuxiliaryCallId,
    task: &CallTask,
    status: &str,
) -> Result<(), StoreError> {
    crate::records::tasks::put_task(
        connection,
        conversation,
        CALL_TASK,
        call_id.as_str(),
        status,
        None,
        task,
    )
}

#[derive(Debug)]
pub struct RequestRow {
    pub call_id: AuxiliaryCallId,
    pub ordinal: u32,
    pub request_id: RequestId,
    pub model: String,
    pub invocation: rustx_model::auxiliary::AuxiliaryInvocationIdentity,
    pub started_sequence: u64,
    pub terminal_sequence: Option<u64>,
    pub terminal_kind: Option<AuxiliaryRequestTerminal>,
}

pub fn request_row_tx(
    transaction: &Transaction<'_>,
    request_id: &RequestId,
) -> Result<Option<RequestRow>, StoreError> {
    request_row_query(transaction, request_id)
}

pub fn request_row_query(
    connection: &Connection,
    request_id: &RequestId,
) -> Result<Option<RequestRow>, StoreError> {
    let Some(sequence) = event_sequence(connection, &request_started_event_id(request_id))? else {
        return Ok(None);
    };
    let start = event_at_connection(connection, sequence)?
        .ok_or_else(|| storage("missing auxiliary request start"))?;
    let RuntimeEvent::ModelRequestStarted {
        owner: ModelRequestOwner::Auxiliary { call_id, ordinal },
        request_id: started_request,
        model,
    } = start.event
    else {
        return Err(storage("auxiliary request id names another event kind"));
    };
    if started_request != *request_id {
        return Err(storage(
            "auxiliary request start disagrees with its event id",
        ));
    }
    let task = read_call_task(connection, &start.conversation_id, &call_id)?
        .ok_or_else(|| storage("auxiliary request has no Call task"))?;
    if task.requests.get(ordinal as usize) != Some(request_id) {
        return Err(storage(
            "auxiliary request does not occupy its Call ordinal",
        ));
    }
    let invocation = task
        .invocation
        .ok_or_else(|| storage("auxiliary request has no frozen invocation"))?;
    let (terminal_sequence, terminal_kind) =
        match crate::sqlite::request::snapshot::find_request_outcome_event(connection, request_id)?
        {
            Some(terminal) => {
                let kind = match &terminal.event {
                    RuntimeEvent::ModelRequestCompleted { .. } => {
                        AuxiliaryRequestTerminal::Completed
                    }
                    RuntimeEvent::ModelRequestFailed { .. } => AuxiliaryRequestTerminal::Failed,
                    _ => unreachable!("request outcome probe verifies the kind"),
                };
                (Some(terminal.sequence), Some(kind))
            }
            None => (None, None),
        };
    Ok(Some(RequestRow {
        call_id,
        ordinal,
        request_id: started_request,
        model,
        invocation,
        started_sequence: sequence,
        terminal_sequence,
        terminal_kind,
    }))
}

pub fn call_request_ids(
    connection: &Connection,
    conversation: &ConversationId,
    call_id: &AuxiliaryCallId,
) -> Result<Vec<RequestId>, StoreError> {
    let task = read_call_task(connection, conversation, call_id)?
        .ok_or_else(|| storage("auxiliary Call has no task"))?;
    if task.requests.len() > 3 {
        return Err(storage("auxiliary Call exceeds its request limit"));
    }
    Ok(task.requests)
}

pub fn first_call_request(
    connection: &Connection,
    conversation: &ConversationId,
    call_id: &AuxiliaryCallId,
) -> Result<Option<RequestRow>, StoreError> {
    call_request_ids(connection, conversation, call_id)?
        .first()
        .map(|id| request_row_query(connection, id))
        .transpose()
        .map(Option::flatten)
}

pub fn open_request_query(
    connection: &Connection,
    conversation: &ConversationId,
    call_id: &AuxiliaryCallId,
) -> Result<Option<RequestId>, StoreError> {
    for id in call_request_ids(connection, conversation, call_id)? {
        let row = request_row_query(connection, &id)?
            .ok_or_else(|| storage("missing auxiliary Call request"))?;
        if row.terminal_sequence.is_none() {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

pub fn next_request_ordinal_tx(
    transaction: &Transaction<'_>,
    conversation: &ConversationId,
    call_id: &AuxiliaryCallId,
) -> Result<u32, StoreError> {
    u32::try_from(call_request_ids(transaction, conversation, call_id)?.len())
        .map_err(|_| storage("auxiliary request ordinals are exhausted"))
}

pub fn request_snapshot_exists(
    transaction: &Transaction<'_>,
    request_id: &RequestId,
) -> Result<bool, StoreError> {
    Ok(request_snapshot_started_sequence(transaction, request_id)?.is_some())
}

#[derive(Debug)]
pub struct OwnerRow {
    pub owner: ModelRequestOwner,
    pub start_sequence: u64,
    pub terminal_sequence: Option<u64>,
    pub terminal_kind: Option<&'static str>,
}

pub fn owner_row_tx(
    transaction: &Transaction<'_>,
    request_id: &RequestId,
) -> Result<Option<OwnerRow>, StoreError> {
    owner_row_query(transaction, request_id)
}

pub fn owner_row_query(
    connection: &Connection,
    request_id: &RequestId,
) -> Result<Option<OwnerRow>, StoreError> {
    use crate::sqlite::request::snapshot::{find_request_outcome_event, find_request_start_event};
    let Some(start) = find_request_start_event(connection, request_id)? else {
        return Ok(None);
    };
    let RuntimeEvent::ModelRequestStarted { owner, .. } = start.event else {
        unreachable!("request start probe verifies the event kind");
    };
    let terminal = find_request_outcome_event(connection, request_id)?;
    if terminal.as_ref().is_some_and(|event| {
        event.sequence <= start.sequence
            || event.conversation_id != start.conversation_id
            || event.event.model_request_owner() != Some(&owner)
    }) {
        return Err(StoreError::InvalidReference(format!(
            "request {request_id} terminal disagrees with its start"
        )));
    }
    Ok(Some(OwnerRow {
        owner,
        start_sequence: start.sequence,
        terminal_sequence: terminal.as_ref().map(|event| event.sequence),
        terminal_kind: terminal
            .as_ref()
            .and_then(|event| terminal_kind(&event.event)),
    }))
}

pub fn event_at_connection(
    connection: &Connection,
    sequence: u64,
) -> Result<Option<RuntimeEventEnvelope>, StoreError> {
    let conv_key: String = connection
        .query_row("SELECT rustx_conversation()", [], |r| r.get(0))
        .map_err(|error| sqlite_error(&error, format!("auxiliary conversation key: {error}")))?;
    let row = connection
        .query_row(
            "SELECT length(CAST(event_json AS BLOB)),
                    wire_sequence,wire_conversation_id,event_id,attempt_num,attempt_id,turn_num,turn_id,event_timestamp,
                    CASE WHEN length(CAST(event_json AS BLOB))<=?2 THEN event_json END
             FROM entries INDEXED BY entries_wire
             WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?1",
            rusqlite::params![
                seq_to_i64(sequence)?,
                i64::try_from(AUXILIARY_TERMINAL_ENVELOPE_ENCODED_MAX)
                    .map_err(|_| storage("auxiliary terminal limit"))?
            ],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, u64>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<i64>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, Option<String>>(9)?,
                ))
            },
        )
        .optional()
        .map_err(|error| sqlite_error(&error, format!("auxiliary event lookup: {error}")))?;
    let Some((
        encoded_bytes,
        seq,
        wire_conv,
        event_id,
        attempt_num,
        attempt_raw,
        turn_num,
        turn_raw,
        timestamp,
        payload,
    )) = row
    else {
        return Ok(None);
    };
    if u64::try_from(encoded_bytes)
        .map_err(|_| storage("auxiliary event encoded length is negative"))?
        > AUXILIARY_TERMINAL_ENVELOPE_ENCODED_MAX as u64
    {
        return Err(StoreError::ResourceBoundExceeded(
            "auxiliary source event exceeds its encoded byte bound".into(),
        ));
    }
    let payload = payload.ok_or_else(|| {
        StoreError::ResourceBoundExceeded(
            "auxiliary source event exceeds its encoded byte bound".into(),
        )
    })?;
    let event = crate::sqlite::event_envelope::decode_envelope(
        &conv_key,
        seq,
        wire_conv,
        event_id,
        attempt_num,
        attempt_raw,
        turn_num,
        turn_raw,
        &timestamp,
        &payload,
    )?;
    if event.sequence != sequence {
        return Err(StoreError::InvalidReference(
            "auxiliary event disagrees with its Journal sequence".into(),
        ));
    }
    Ok(Some(event))
}

pub struct AuditFactRow {
    pub sequence: u64,
    pub kind: &'static str,
    pub call_id: AuxiliaryCallId,
    pub request_id: Option<RequestId>,
    pub ordinal: Option<u32>,
}

pub fn audit_fact_row(
    connection: &Connection,
    sequence: u64,
) -> Result<Option<AuditFactRow>, StoreError> {
    let Some(event) = event_at_connection(connection, sequence)? else {
        return Ok(None);
    };
    let (kind, call_id, request) = match &event.event {
        RuntimeEvent::AuxiliaryCallStarted { call_id, .. } => ("call_started", call_id, None),
        RuntimeEvent::AuxiliaryCallSettled { call_id, .. } => ("call_settled", call_id, None),
        RuntimeEvent::ModelRequestStarted {
            owner: ModelRequestOwner::Auxiliary { call_id, ordinal },
            request_id,
            ..
        } => ("request_started", call_id, Some((request_id, *ordinal))),
        RuntimeEvent::ModelRequestCompleted {
            owner: ModelRequestOwner::Auxiliary { call_id, ordinal },
            request_id,
            ..
        }
        | RuntimeEvent::ModelRequestFailed {
            owner: ModelRequestOwner::Auxiliary { call_id, ordinal },
            request_id,
            ..
        } => ("request_settled", call_id, Some((request_id, *ordinal))),
        RuntimeEvent::AuxiliaryRetryScheduled {
            call_id,
            request_id,
            next_ordinal,
            ..
        } => (
            "retry_scheduled",
            call_id,
            Some((
                request_id,
                next_ordinal.checked_sub(1).ok_or_else(|| {
                    StoreError::InvalidReference("invalid auxiliary retry ordinal".into())
                })?,
            )),
        ),
        _ => return Ok(None),
    };
    let row = AuditFactRow {
        sequence,
        kind,
        call_id: call_id.clone(),
        request_id: request.map(|(id, _)| id.clone()),
        ordinal: request.map(|(_, ordinal)| ordinal),
    };
    validate_audit_fact_event(&event, &row)?;
    Ok(Some(row))
}

fn validate_audit_fact_event(
    event: &RuntimeEventEnvelope,
    row: &AuditFactRow,
) -> Result<(), StoreError> {
    if event.sequence != row.sequence {
        return Err(StoreError::InvalidReference(
            "auxiliary audit sequence disagrees with its Journal fact".into(),
        ));
    }
    match (&event.event, row.kind) {
        (
            RuntimeEvent::AuxiliaryRetryScheduled {
                call_id,
                request_id,
                next_ordinal,
                ..
            },
            "retry_scheduled",
        ) if &row.call_id == call_id
            && row.request_id.as_ref() == Some(request_id)
            && row.ordinal == next_ordinal.checked_sub(1)
            && event.event_id == crate::auxiliary::retry_event_id(request_id) => {}
        (
            RuntimeEvent::AuxiliaryCallStarted { call_id, .. }
            | RuntimeEvent::AuxiliaryCallSettled { call_id, .. },
            "call_started" | "call_settled",
        ) => {
            let expected_kind = if matches!(event.event, RuntimeEvent::AuxiliaryCallStarted { .. })
            {
                "call_started"
            } else {
                "call_settled"
            };
            if row.kind != expected_kind
                || &row.call_id != call_id
                || row.request_id.is_some()
                || row.ordinal.is_some()
                || event.event_id
                    != if expected_kind == "call_started" {
                        call_started_event_id(call_id)
                    } else {
                        call_settled_event_id(call_id)
                    }
            {
                return Err(StoreError::InvalidReference(
                    "auxiliary Call audit payload disagrees with its Journal fact".into(),
                ));
            }
        }
        (
            RuntimeEvent::ModelRequestStarted {
                owner: ModelRequestOwner::Auxiliary { call_id, ordinal },
                request_id,
                ..
            },
            "request_started",
        ) => {
            if &row.call_id != call_id
                || row.request_id.as_ref() != Some(request_id)
                || row.ordinal != Some(*ordinal)
                || event.event_id != request_started_event_id(request_id)
            {
                return Err(StoreError::InvalidReference(
                    "auxiliary request-start audit payload disagrees with its Journal fact".into(),
                ));
            }
        }
        (
            RuntimeEvent::ModelRequestCompleted {
                owner: ModelRequestOwner::Auxiliary { call_id, ordinal },
                request_id,
                ..
            }
            | RuntimeEvent::ModelRequestFailed {
                owner: ModelRequestOwner::Auxiliary { call_id, ordinal },
                request_id,
                ..
            },
            "request_settled",
        ) => {
            let completed = matches!(event.event, RuntimeEvent::ModelRequestCompleted { .. });
            if &row.call_id != call_id
                || row.request_id.as_ref() != Some(request_id)
                || row.ordinal != Some(*ordinal)
                || event.event_id != request_terminal_event_id(request_id, completed)
            {
                return Err(StoreError::InvalidReference(
                    "auxiliary request-terminal audit payload disagrees with its Journal fact"
                        .into(),
                ));
            }
        }
        _ => {
            return Err(StoreError::InvalidReference(
                "auxiliary audit kind disagrees with its Journal fact".into(),
            ));
        }
    }
    Ok(())
}

pub fn require_audit_fact(
    connection: &Connection,
    sequence: u64,
    kind: &str,
    call_id: &AuxiliaryCallId,
    request_id: Option<&RequestId>,
    ordinal: Option<u32>,
) -> Result<(), StoreError> {
    let row = audit_fact_row(connection, sequence)?.ok_or_else(|| {
        StoreError::InvalidReference(format!(
            "auxiliary {kind} evidence is missing from the Journal"
        ))
    })?;
    if row.kind != kind
        || &row.call_id != call_id
        || row.request_id.as_ref() != request_id
        || row.ordinal != ordinal
    {
        return Err(StoreError::InvalidReference(format!(
            "auxiliary {kind} audit payload disagrees with its mandatory identity"
        )));
    }
    Ok(())
}

pub fn request_id_from_event(event: &RuntimeEvent) -> Option<&RequestId> {
    match event {
        RuntimeEvent::ModelRequestStarted { request_id, .. }
        | RuntimeEvent::ModelRequestCompleted { request_id, .. }
        | RuntimeEvent::ModelRequestFailed { request_id, .. } => Some(request_id),
        _ => None,
    }
}

pub fn validate_request_terminal_for_row(
    conversation_id: &ConversationId,
    request: &RequestRow,
    terminal: &RuntimeEventEnvelope,
) -> Result<(), StoreError> {
    validate_terminal_envelope_shape(terminal, conversation_id, false)?;
    let (owner, request_id, kind) = match &terminal.event {
        RuntimeEvent::ModelRequestCompleted {
            owner, request_id, ..
        } => (owner, request_id, AuxiliaryRequestTerminal::Completed),
        RuntimeEvent::ModelRequestFailed {
            owner, request_id, ..
        } => (owner, request_id, AuxiliaryRequestTerminal::Failed),
        _ => {
            return Err(StoreError::InvalidReference(
                "auxiliary request terminal names a non-terminal event".into(),
            ));
        }
    };
    if request_id != &request.request_id
        || owner
            != &(ModelRequestOwner::Auxiliary {
                call_id: request.call_id.clone(),
                ordinal: request.ordinal,
            })
        || request.terminal_kind != Some(kind)
    {
        return Err(StoreError::InvalidReference(
            "auxiliary request terminal disagrees with its request index".into(),
        ));
    }
    Ok(())
}

pub fn validate_owner_row_tx(
    transaction: &Connection,
    conversation_id: &ConversationId,
    request_id: &RequestId,
    indexed: &OwnerRow,
) -> Result<(), StoreError> {
    let start = event_at_connection(transaction, indexed.start_sequence)?.ok_or_else(|| {
        StoreError::InvalidReference(format!(
            "request {request_id} owner index has no authoritative start fact"
        ))
    })?;
    if start.conversation_id != *conversation_id
        || request_id_from_event(&start.event) != Some(request_id)
        || start.event.model_request_owner() != Some(&indexed.owner)
    {
        return Err(StoreError::InvalidReference(format!(
            "request {request_id} owner index disagrees with its start fact"
        )));
    }
    if let ModelRequestOwner::Auxiliary { .. } = indexed.owner
        && start.event_id != request_started_event_id(request_id)
    {
        return Err(StoreError::InvalidReference(format!(
            "auxiliary request {request_id} start has a noncanonical event identity"
        )));
    }
    match (indexed.terminal_sequence, indexed.terminal_kind) {
        (None, None) => {}
        (Some(sequence), Some(kind)) => {
            let terminal = event_at_connection(transaction, sequence)?.ok_or_else(|| {
                StoreError::InvalidReference(format!(
                    "request {request_id} owner terminal index has no Journal fact"
                ))
            })?;
            if terminal.conversation_id != *conversation_id
                || request_id_from_event(&terminal.event) != Some(request_id)
                || terminal.event.model_request_owner() != Some(&indexed.owner)
                || terminal_kind(&terminal.event) != Some(kind)
            {
                return Err(StoreError::InvalidReference(format!(
                    "request {request_id} owner terminal disagrees with its Journal fact"
                )));
            }
            if let ModelRequestOwner::Auxiliary { call_id, ordinal } = &indexed.owner {
                require_audit_fact(
                    transaction,
                    sequence,
                    "request_settled",
                    call_id,
                    Some(request_id),
                    Some(*ordinal),
                )?;
            }
        }
        _ => {
            return Err(StoreError::InvalidReference(format!(
                "request {request_id} owner terminal sequence/kind pair is incomplete"
            )));
        }
    }
    if let ModelRequestOwner::Auxiliary { call_id, ordinal } = &indexed.owner {
        require_audit_fact(
            transaction,
            indexed.start_sequence,
            "request_started",
            call_id,
            Some(request_id),
            Some(*ordinal),
        )?;
    }
    Ok(())
}

pub fn request_snapshot_started_sequence(
    transaction: &Transaction<'_>,
    request_id: &RequestId,
) -> Result<Option<u64>, StoreError> {
    crate::sqlite::request::document::position(transaction, request_id)
}

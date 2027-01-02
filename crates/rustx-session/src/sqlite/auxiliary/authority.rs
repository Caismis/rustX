use super::super::sqlite_error;

use super::{
    AuxiliaryAuditCut, AuxiliaryBusinessSource, AuxiliaryCallStart, AuxiliaryInputEvidence,
    CompactionOperationId, Connection, ConversationId, MessageId, ModelRequestOwner,
    ResourceLimits, RuntimeEvent, RuntimeEventEnvelope, StoreError, Transaction, call_audit_at_tx,
    call_row_tx, call_started_event_id, journal_prefix, next_request_ordinal_tx,
    open_request_query, owner_row_tx, params, request_row_tx, request_snapshot_exists,
    request_started_event_id, seq_to_i64, validate_call_start_input,
    validate_request_start_coordinates, validate_terminal_envelope_shape,
};

pub fn ledger_frontier(connection: &Connection) -> Result<u64, StoreError> {
    let value: i64 = connection
        .query_row(
            "SELECT coalesce(max(message_ordinal),0) FROM conversation_entries WHERE message_ordinal IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .map_err(|error| sqlite_error(&error, format!("auxiliary Ledger frontier: {error}")))?;
    u64::try_from(value)
        .map_err(|_| StoreError::InvalidReference("Ledger frontier is negative".into()))
}

pub fn require_message_in_ledger(
    connection: &Connection,
    message_id: &MessageId,
    through: u64,
) -> Result<(), StoreError> {
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM conversation_entries
             WHERE message_id=?1 AND message_ordinal<=?2)",
            params![message_id.as_str(), seq_to_i64(through)?],
            |row| row.get(0),
        )
        .map_err(|error| sqlite_error(&error, format!("auxiliary MessageId lookup: {error}")))?;
    if !exists {
        return Err(StoreError::InvalidReference(format!(
            "auxiliary source MessageId {message_id} is not visible at its historical input cut"
        )));
    }
    Ok(())
}

pub fn require_human_message_in_ledger(
    connection: &Connection,
    message_id: &MessageId,
    through: u64,
) -> Result<(), StoreError> {
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM conversation_entries
               WHERE message_id=?1 AND message_ordinal<=?2
                 AND message_role=1
                 AND json_extract(record,'$.message.source')='human'
             )",
            params![message_id.as_str(), seq_to_i64(through)?],
            |row| row.get(0),
        )
        .map_err(|error| sqlite_error(&error, format!("auxiliary HumanMessage lookup: {error}")))?;
    if !exists {
        return Err(StoreError::InvalidReference(format!(
            "auxiliary HumanMessage source {message_id} is not a visible canonical Human message"
        )));
    }
    Ok(())
}

pub fn require_compaction_operation_through(
    connection: &Connection,
    operation_id: &CompactionOperationId,
    through_journal: u64,
) -> Result<(), StoreError> {
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM event_refs
               WHERE conversation_id=rustx_conversation_row() AND scope_kind=5 AND ref_key=?1
                 AND kind_code IN (33,38,39)
                 AND wire_sequence<=?2
             )",
            params![operation_id.as_str(), seq_to_i64(through_journal)?],
            |row| row.get(0),
        )
        .map_err(|error| {
            sqlite_error(
                &error,
                format!("auxiliary Compaction source lookup: {error}"),
            )
        })?;
    if !exists {
        return Err(StoreError::InvalidReference(format!(
            "auxiliary Compaction source {operation_id} is not visible at the business-source validation frontier"
        )));
    }
    Ok(())
}

fn validate_preceding_call(
    connection: &Connection,
    conversation: &ConversationId,
    operation: &CompactionOperationId,
    preceding: Option<&rustx_model::auxiliary::AuxiliaryCallRef>,
    through_journal: u64,
) -> Result<(), StoreError> {
    use rusqlite::OptionalExtension;
    let latest: Option<String> = connection.query_row(
        concat!("SELECT json_extract(e.event_json,'$.call_id') FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=6 AND r.ref_key=?1 AND r.kind_code=", journal_key!(auxiliary_call_started), " AND r.wire_sequence<=?2 ORDER BY r.wire_sequence DESC LIMIT 1"),
        params![operation.as_str(), seq_to_i64(through_journal)?], |row| row.get(0),
    ).optional().map_err(|error| sqlite_error(&error, error.to_string()))?;
    match (latest, preceding) {
        (None, None) => Ok(()),
        (Some(latest), Some(reference))
            if latest == reference.call_id.as_str()
                && reference.conversation_id == *conversation
                && reference.through_journal > 0
                && reference.through_journal <= through_journal =>
        {
            let settled = super::call_row_query(connection, &reference.call_id)?
                .and_then(|call| call.settled_sequence)
                .is_some_and(|sequence| sequence <= reference.through_journal);
            if settled {
                Ok(())
            } else {
                Err(StoreError::InvalidReference(
                    "preceding Compaction Call is not settled at its declared cut".into(),
                ))
            }
        }
        _ => Err(StoreError::InvalidReference(
            "preceding Compaction Call must name the latest settled Call of this operation".into(),
        )),
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "Validate the complete frozen Call authority at its admission frontier"
)]
pub fn validate_call_start_authority_tx(
    connection: &Connection,
    conversation_id: &ConversationId,
    start: &AuxiliaryCallStart,
    through_journal: u64,
) -> Result<(), StoreError> {
    validate_call_start_input(start)?;
    super::sources::verify(connection, start)?;
    match &start.input {
        AuxiliaryInputEvidence::Historical { cut }
        | AuxiliaryInputEvidence::Compaction { cut, .. } => {
            #[cfg(any(test, feature = "test-hooks"))]
            let _probe = super::super::start_probe::activate(
                start.call_id.as_str(),
                super::super::AuxiliaryStartProbe::HistoricalCut,
            );
            if cut.conversation_id != *conversation_id {
                return Err(StoreError::ConversationIdMismatch {
                    stored: conversation_id.clone(),
                    requested: cut.conversation_id.clone(),
                });
            }
            if cut.journal.0 > through_journal {
                return Err(StoreError::InvalidReference(
                    "auxiliary historical input cut is after its Call admission frontier".into(),
                ));
            }
            crate::sqlite::compaction_resources::validate(
                connection,
                conversation_id,
                cut,
                ResourceLimits::default(),
            )?;
            for message_id in &start.selected_message_ids {
                require_message_in_ledger(connection, message_id, cut.ledger.0)?;
            }
        }
        AuxiliaryInputEvidence::Temporary => {
            if !start.selected_message_ids.is_empty() {
                return Err(StoreError::InvalidReference(
                    "temporary auxiliary input cannot name selected historical MessageIds".into(),
                ));
            }
        }
    }
    if let AuxiliaryInputEvidence::Compaction {
        cut,
        previous_summary: Some(previous),
        ..
    } = &start.input
    {
        let AuxiliaryBusinessSource::Compaction { operation_id, .. } = &start.business_source
        else {
            return Err(StoreError::InvalidReference(
                "compaction input requires a Compaction owner".into(),
            ));
        };
        super::super::auxiliary_lineage::validate_previous_summary(
            connection,
            conversation_id,
            &start.call_id,
            operation_id,
            previous,
            cut,
            through_journal,
        )?;
    }
    match &start.business_source {
        AuxiliaryBusinessSource::Independent | AuxiliaryBusinessSource::Business { .. } => {}
        AuxiliaryBusinessSource::Submission { identity } => {
            if identity.encoding != 1 || identity.correlation.as_str().len() > 128 {
                return Err(StoreError::InvalidReference(
                    "unsupported auxiliary submission encoding or correlation".into(),
                ));
            }
        }
        AuxiliaryBusinessSource::Compaction {
            operation_id,
            preceding_call,
        } => {
            #[cfg(any(test, feature = "test-hooks"))]
            let _probe = super::super::start_probe::activate(
                start.call_id.as_str(),
                super::super::AuxiliaryStartProbe::CompactionFrontier,
            );
            require_compaction_operation_through(connection, operation_id, through_journal)?;
            validate_preceding_call(
                connection,
                conversation_id,
                operation_id,
                preceding_call.as_ref(),
                through_journal,
            )?;
        }
        AuxiliaryBusinessSource::HumanMessage { message_id } => {
            require_human_message_in_ledger(connection, message_id, ledger_frontier(connection)?)?;
        }
    }
    Ok(())
}

pub fn validate_call_event_tx(
    transaction: &Transaction<'_>,
    envelope: &RuntimeEventEnvelope,
) -> Result<(), StoreError> {
    match &envelope.event {
        RuntimeEvent::AuxiliaryCallStarted {
            call_id,
            purpose,
            trigger,
            business_source,
            input,
            semantic_input_fingerprint,
            invocation_fingerprint,
            selected_message_ids,
        } => {
            if envelope.attempt_id.is_some() || envelope.turn_id.is_some() {
                return Err(StoreError::InvalidReference(
                    "auxiliary Call facts must not carry an Attempt or Turn envelope".into(),
                ));
            }
            if envelope.event_id != call_started_event_id(call_id) {
                return Err(StoreError::InvalidReference(
                    "auxiliary Call start has a noncanonical event identity".into(),
                ));
            }
            let start = AuxiliaryCallStart {
                call_id: call_id.clone(),
                purpose: purpose.clone(),
                trigger: trigger.clone(),
                business_source: business_source.clone(),
                input: input.clone(),
                semantic_input_fingerprint: semantic_input_fingerprint.clone(),
                invocation_fingerprint: invocation_fingerprint.clone(),
                selected_message_ids: selected_message_ids.clone(),
            };
            validate_call_start_authority_tx(
                transaction,
                &envelope.conversation_id,
                &start,
                journal_prefix(transaction)?,
            )?;
        }
        RuntimeEvent::AuxiliaryCallSettled {
            call_id,
            outcome,
            request_evidence,
        } => {
            if request_evidence.is_none() {
                super::retry::validate_call_only(
                    transaction,
                    &envelope.conversation_id,
                    call_id,
                    *outcome,
                    None,
                )?;
            }
            validate_terminal_envelope_shape(envelope, &envelope.conversation_id, true)?;
            let call = call_row_tx(transaction, call_id)?.ok_or_else(|| {
                StoreError::InvalidReference(format!(
                    "auxiliary Call {call_id} settled without a start"
                ))
            })?;
            if call.settled_sequence.is_some() {
                return Err(StoreError::TerminalViolation(format!(
                    "auxiliary Call {call_id} is already terminal"
                )));
            }
            if open_request_query(transaction, &envelope.conversation_id, call_id)?.is_some() {
                return Err(StoreError::InvalidReference(format!(
                    "auxiliary Call {call_id} cannot settle while a request is open"
                )));
            }
        }
        _ => {
            return Err(StoreError::InvalidReference(
                "Call validation received a non-Call fact".into(),
            ));
        }
    }
    Ok(())
}

pub fn validate_request_start_event_tx(
    transaction: &Transaction<'_>,
    envelope: &RuntimeEventEnvelope,
) -> Result<(), StoreError> {
    if envelope.attempt_id.is_some() || envelope.turn_id.is_some() {
        return Err(StoreError::InvalidReference(
            "auxiliary request start must not carry an Attempt or Turn envelope".into(),
        ));
    }
    let RuntimeEvent::ModelRequestStarted {
        owner: ModelRequestOwner::Auxiliary { call_id, ordinal },
        request_id,
        model,
    } = &envelope.event
    else {
        return Err(StoreError::InvalidReference(
            "auxiliary request validation requires an auxiliary-owned start".into(),
        ));
    };
    validate_request_start_coordinates(*ordinal, request_id, model)?;
    if envelope.event_id != request_started_event_id(request_id) {
        return Err(StoreError::InvalidReference(
            "auxiliary request start has a noncanonical event identity".into(),
        ));
    }
    let call = call_row_tx(transaction, call_id)?.ok_or_else(|| {
        StoreError::InvalidReference(format!(
            "auxiliary request {request_id} requires active Call {call_id}"
        ))
    })?;
    let _ = call_audit_at_tx(
        transaction,
        &envelope.conversation_id,
        call_id,
        AuxiliaryAuditCut {
            journal: call.started_sequence,
        },
    )?
    .ok_or_else(|| {
        StoreError::InvalidReference(format!(
            "auxiliary request {request_id} has no authoritative Call start"
        ))
    })?;
    if call.settled_sequence.is_some() {
        return Err(StoreError::TerminalViolation(format!(
            "auxiliary Call {call_id} is terminal"
        )));
    }
    if let Some(open) = open_request_query(transaction, &envelope.conversation_id, call_id)? {
        return Err(StoreError::InvalidReference(format!(
            "auxiliary Call {call_id} already has open request {open}"
        )));
    }
    let expected = next_request_ordinal_tx(transaction, &envelope.conversation_id, call_id)?;
    if *ordinal != expected {
        return Err(StoreError::InvalidReference(format!(
            "auxiliary request ordinal {ordinal} is not the required next ordinal {expected}"
        )));
    }
    if *ordinal >= 3 {
        return Err(StoreError::InvalidReference(
            "auxiliary Call confirmed-start limit is three".into(),
        ));
    }
    if *ordinal > 0 {
        let scheduled: bool = transaction.query_row(
            concat!("SELECT EXISTS(SELECT 1 FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=14 AND r.ref_key=?1 AND r.kind_code=", journal_key!(auxiliary_retry_scheduled), " AND json_extract(e.event_json,'$.next_ordinal')=?2)"),
            params![call_id.as_str(), ordinal], |row| row.get(0),
        ).map_err(|error| sqlite_error(&error, error.to_string()))?;
        if !scheduled {
            return Err(StoreError::InvalidReference(
                "auxiliary next request lacks committed retry authorization".into(),
            ));
        }
    }
    if request_snapshot_exists(transaction, request_id)? {
        return Err(StoreError::InvalidReference(format!(
            "auxiliary request {request_id} conflicts with a primary Request Snapshot"
        )));
    }
    Ok(())
}

pub fn validate_request_terminal_event_tx(
    transaction: &Transaction<'_>,
    envelope: &RuntimeEventEnvelope,
) -> Result<(), StoreError> {
    validate_terminal_envelope_shape(envelope, &envelope.conversation_id, true)?;
    let (RuntimeEvent::ModelRequestCompleted {
        owner, request_id, ..
    }
    | RuntimeEvent::ModelRequestFailed {
        owner, request_id, ..
    }) = &envelope.event
    else {
        unreachable!("terminal validation received another fact")
    };
    let ModelRequestOwner::Auxiliary { call_id, ordinal } = owner else {
        return Err(StoreError::InvalidReference(
            "auxiliary terminal validation received an Agent owner".into(),
        ));
    };
    let request = request_row_tx(transaction, request_id)?.ok_or_else(|| {
        StoreError::InvalidReference(format!(
            "auxiliary request terminal names unstarted request {request_id}"
        ))
    })?;
    if &request.call_id != call_id || request.ordinal != *ordinal {
        return Err(StoreError::InvalidReference(format!(
            "auxiliary request terminal for {request_id} disagrees with its authoritative owner"
        )));
    }
    if request.terminal_sequence.is_some() {
        return Err(StoreError::TerminalViolation(format!(
            "auxiliary request {request_id} already has a terminal"
        )));
    }
    let call = call_row_tx(transaction, call_id)?.ok_or_else(|| {
        StoreError::InvalidReference(format!("auxiliary request {request_id} has no Call start"))
    })?;
    if call.settled_sequence.is_some() {
        return Err(StoreError::TerminalViolation(format!(
            "auxiliary Call {call_id} is already terminal"
        )));
    }
    let indexed = owner_row_tx(transaction, request_id)?.ok_or_else(|| {
        StoreError::InvalidReference(format!("auxiliary request {request_id} has no owner index"))
    })?;
    if indexed.owner != *owner
        || indexed.start_sequence != request.started_sequence
        || indexed.terminal_sequence.is_some()
    {
        return Err(StoreError::InvalidReference(format!(
            "auxiliary request terminal for {request_id} disagrees with its owner index"
        )));
    }
    Ok(())
}

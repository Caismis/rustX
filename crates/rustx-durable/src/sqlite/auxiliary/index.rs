//! Request owner lookup and auxiliary task settlement.

use super::{
    AUXILIARY_TERMINAL_ENVELOPE_ENCODED_MAX, AuxiliaryAuditCut, ConversationId,
    ConversationStoreError, ModelRequestOwner, RequestId, RuntimeEvent, RuntimeEventEnvelope,
    Transaction, bounded_encoded_len, call_row_tx, journal_prefix, owner_row_tx,
    request_audit_at_tx, request_row_tx, request_snapshot_started_sequence, validate_owner_row_tx,
};

pub fn load_request_owner_tx(
    transaction: &Transaction<'_>,
    conversation_id: &ConversationId,
    request_id: &RequestId,
) -> Result<Option<ModelRequestOwner>, ConversationStoreError> {
    if let Some(indexed) = owner_row_tx(transaction, request_id)? {
        match &indexed.owner {
            ModelRequestOwner::Agent { .. } => {
                crate::sqlite::request::snapshot::verified_started_request_tx(
                    transaction,
                    conversation_id,
                    request_id,
                )?;
            }
            ModelRequestOwner::Auxiliary { call_id, ordinal } => {
                validate_owner_row_tx(transaction, conversation_id, request_id, &indexed)?;
                let request = request_row_tx(transaction, request_id)?.ok_or_else(|| {
                    ConversationStoreError::InvalidReference(format!(
                        "auxiliary request {request_id} has an owner but no request index"
                    ))
                })?;
                let call = call_row_tx(transaction, call_id)?.ok_or_else(|| {
                    ConversationStoreError::InvalidReference(format!(
                        "auxiliary request {request_id} has no Call authority"
                    ))
                })?;
                if request.call_id != *call_id
                    || request.ordinal != *ordinal
                    || request.started_sequence != indexed.start_sequence
                    || call.started_sequence >= request.started_sequence
                {
                    return Err(ConversationStoreError::InvalidReference(format!(
                        "auxiliary request {request_id} indexes disagree with its authority"
                    )));
                }
                let _ = request_audit_at_tx(
                    transaction,
                    conversation_id,
                    request_id,
                    AuxiliaryAuditCut {
                        journal: journal_prefix(transaction)?,
                    },
                )?;
            }
        }
        return Ok(Some(indexed.owner));
    }
    if crate::sqlite::request::snapshot::has_request_journal_fact_tx(transaction, request_id)?
        || request_snapshot_started_sequence(transaction, request_id)?.is_some()
    {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request {request_id} has durable evidence without its request-start owner"
        )));
    }
    Ok(None)
}

pub fn index_event_tx(
    transaction: &Transaction<'_>,
    event: &RuntimeEventEnvelope,
) -> Result<(), ConversationStoreError> {
    match &event.event {
        RuntimeEvent::AuxiliaryCallStarted { .. } => {
            bounded_encoded_len(
                event,
                AUXILIARY_TERMINAL_ENVELOPE_ENCODED_MAX,
                "auxiliary Call start event",
            )?;
        }
        RuntimeEvent::AuxiliaryCallSettled { call_id, .. } => {
            let task = super::rows::read_call_task(transaction, &event.conversation_id, call_id)?
                .ok_or_else(|| {
                ConversationStoreError::InvalidReference(format!(
                    "missing auxiliary Call task {call_id}"
                ))
            })?;
            super::rows::write_call_task(
                transaction,
                &event.conversation_id,
                call_id,
                &task,
                crate::records::tasks::TERMINAL,
            )?;
        }
        _ => {}
    }
    Ok(())
}

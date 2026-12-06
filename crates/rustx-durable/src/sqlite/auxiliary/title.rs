//! Reservation of the native first-Human source for generated titles.

use super::rows::{call_request_ids, read_call_task};
use super::{
    AuxiliaryBusinessSource, AuxiliaryCallId, AuxiliaryCallOutcome, AuxiliaryCallStart,
    AuxiliaryWriteFailure, Connection, ConversationId, ConversationStoreError, DateTime, MessageId,
    RuntimeEvent, SqliteConversationStore, Transaction, Utc, call_row_query, commit,
    persist_event_tx, storage,
};
use crate::auxiliary::AuxiliaryTitleSourceBinding;
use crate::records::documents::{put_document_current, read_document};

pub fn reservation(
    connection: &Connection,
    conversation: &ConversationId,
    message_id: &MessageId,
) -> Result<Option<(AuxiliaryCallId, bool)>, ConversationStoreError> {
    let Some(document) = read_document(
        connection,
        conversation.as_str(),
        "title",
        message_id.as_str(),
    )?
    else {
        return Ok(None);
    };
    let call_id: AuxiliaryCallId = super::decode(&document.content, "title source reservation")?;
    let call = call_row_query(connection, &call_id)?
        .ok_or_else(|| storage("Title source Call is unavailable"))?;
    let started = !call_request_ids(connection, conversation, &call_id)?.is_empty();
    Ok((started || call.settled_sequence.is_none()).then_some((call_id, started)))
}

pub fn associate(
    transaction: &Transaction<'_>,
    conversation: &ConversationId,
    start: &AuxiliaryCallStart,
    source: &AuxiliaryTitleSourceBinding,
) -> Result<(), ConversationStoreError> {
    if source.conversation_id != *conversation {
        return Err(storage("Title admission belongs to another Conversation"));
    }
    let first = super::super::canonical::first_human::read(transaction, conversation)?
        .ok_or_else(|| storage("Title admission has no first Human"))?;
    if first.message_id != source.message_id
        || first.position != source.position
        || !first.local
        || !first.eligible
        || first.text.as_ref() != Some(&source.text)
        || start.business_source
            != (AuxiliaryBusinessSource::HumanMessage {
                message_id: source.message_id.clone(),
            })
    {
        return Err(storage(
            "Title source is unavailable or differs from its native first Human",
        ));
    }
    let reservation = serde_json::to_string(&start.call_id)
        .map_err(|error| storage(format!("encode title reservation: {error}")))?;
    put_document_current(
        transaction,
        conversation.as_str(),
        "title",
        source.message_id.as_str(),
        None,
        None,
        &reservation,
    )
}

pub fn confirm_association(
    connection: &Connection,
    call_id: &AuxiliaryCallId,
    source: &AuxiliaryTitleSourceBinding,
) -> Result<(), ConversationStoreError> {
    let first = super::super::canonical::first_human::read(connection, &source.conversation_id)?;
    let task = read_call_task(connection, &source.conversation_id, call_id)?;
    if first.is_some_and(|first| {
        first.position == source.position && first.message_id == source.message_id
    }) && task.and_then(|task| task.title_source).as_ref() == Some(&source.message_id)
    {
        return Ok(());
    }
    Err(storage(
        "Title exact replay lacks its immutable source binding",
    ))
}

impl SqliteConversationStore {
    pub fn recover_title_source(
        &self,
        source: &AuxiliaryTitleSourceBinding,
        timestamp: DateTime<Utc>,
    ) -> Result<(), AuxiliaryWriteFailure> {
        if self.conversation_id != source.conversation_id {
            return Err(AuxiliaryWriteFailure::known(storage(
                "Title recovery source belongs to another Conversation",
            )));
        }
        let mut connection = self.lock().map_err(AuxiliaryWriteFailure::known)?;
        commit::run_auxiliary_write(&mut connection, |transaction| {
            let Some((call_id, false)) =
                reservation(transaction, &self.conversation_id, &source.message_id)?
            else {
                return Ok(());
            };
            let settled = crate::auxiliary::auxiliary_settlement_envelope(
                self.conversation_id.clone(),
                timestamp,
                RuntimeEvent::AuxiliaryCallSettled {
                    call_id,
                    outcome: AuxiliaryCallOutcome::Cancelled,
                    request_evidence: None,
                },
            )?;
            persist_event_tx(
                &self.conn.event_guard,
                transaction,
                &self.conversation_id,
                settled,
            )?;
            Ok(())
        })
    }
}

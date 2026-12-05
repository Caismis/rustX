//! The fixed admission boundary before an attempt prepares its first turn.
#[cfg(any(test, feature = "test-hooks"))]
use super::storage;

use super::{
    ConversationStoreError, RuntimeEvent, RuntimeEventEnvelope, SqliteConversationStore,
    TransactionBehavior, observation_receipt, process_death,
};
use crate::sqlite::journal::persist_event_tx_deferred;
use rustx_types::events::types::EphemeralObservation;

pub fn commit(
    store: &SqliteConversationStore,
    attempt: RuntimeEventEnvelope,
    turn: RuntimeEventEnvelope,
) -> Result<[RuntimeEventEnvelope; 2], ConversationStoreError> {
    let mut connection = store.lock()?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| {
            crate::sqlite::sqlite_error(
                &error,
                format!("attempt and first turn transaction: {error}"),
            )
        })?;
    let events = insert(store, &transaction, attempt, turn)?;
    transaction
        .commit()
        .map_err(|e| super::sqlite_error(&e, "commit attempt start"))?;
    after_commit(&events);
    Ok(events)
}

pub(super) fn after_commit(events: &[RuntimeEventEnvelope; 2]) {
    for event in events {
        process_death::reach_event("after:event", &event.event);
    }
}

pub(super) fn insert(
    store: &SqliteConversationStore,
    transaction: &rusqlite::Transaction<'_>,
    attempt: RuntimeEventEnvelope,
    turn: RuntimeEventEnvelope,
) -> Result<[RuntimeEventEnvelope; 2], ConversationStoreError> {
    let RuntimeEvent::AttemptStarted { attempt_id } = &attempt.event else {
        return Err(storage_identity());
    };
    if !matches!(turn.event, RuntimeEvent::TurnStarted)
        || attempt.attempt_id.as_ref() != Some(attempt_id)
        || turn.attempt_id.as_ref() != Some(attempt_id)
        || attempt.turn_id.is_some()
        || turn
            .turn_id
            .as_ref()
            .map(rustx_types::runtime::identity::TurnId::as_str)
            != Some("1")
        || attempt.conversation_id != turn.conversation_id
    {
        return Err(storage_identity());
    }
    #[cfg(any(test, feature = "test-hooks"))]
    if SqliteConversationStore::consume(&store.fail_event_remaining) {
        return Err(storage("fault injected: event commit"));
    }
    process_death::reach_event("before:event", &attempt.event);
    let mut attempt = persist_event_tx_deferred(
        &store.conn.event_guard,
        transaction,
        &store.conversation_id,
        attempt,
    )?;
    process_death::reach("during:commit_attempt_first_turn");
    process_death::reach_event("before:event", &turn.event);
    let mut turn = persist_event_tx_deferred(
        &store.conn.event_guard,
        transaction,
        &store.conversation_id,
        turn,
    )?;
    let receipt = observation_receipt::attempt_first_turn(
        transaction,
        &store.conversation_id,
        (&attempt.event, Some(&attempt.facts)),
        (&turn.event, Some(&turn.facts)),
    )
    .map(EphemeralObservation::new);
    attempt.event.observation.clone_from(&receipt);
    turn.event.observation = receipt;
    Ok([attempt.event, turn.event])
}

fn storage_identity() -> ConversationStoreError {
    ConversationStoreError::InvalidReference(
        "attempt admission requires its matching AttemptStarted and first TurnStarted".into(),
    )
}

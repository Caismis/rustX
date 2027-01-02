//! The fixed admission boundary before an attempt prepares its first turn.
#[cfg(any(test, feature = "test-hooks"))]
use super::storage;

use super::{
    RuntimeEvent, RuntimeEventEnvelope, Session, StoreError, observation_receipt, process_death,
};
use crate::sqlite::journal::{Append, read_tail};
use rustx_events::types::EphemeralObservation;

pub fn commit(
    store: &Session,
    attempt: RuntimeEventEnvelope,
    turn: RuntimeEventEnvelope,
) -> Result<[RuntimeEventEnvelope; 2], StoreError> {
    let owner = store.clone();
    let events = store.write_batch(move |transaction| {
        insert(
            &owner,
            transaction,
            &mut read_tail(transaction, &owner.conversation_id)?,
            attempt,
            turn,
            None,
        )
    })?;
    after_commit(&events);
    Ok(events)
}

pub(super) fn after_commit(events: &[RuntimeEventEnvelope; 2]) {
    for event in events {
        process_death::reach_event("after:event", &event.event);
    }
}

pub(super) fn insert(
    store: &Session,
    transaction: &crate::sqlite::WriteTx<'_, '_>,
    tail: &mut super::journal::JournalTail,
    attempt: RuntimeEventEnvelope,
    turn: RuntimeEventEnvelope,
    batch: Option<&crate::AdoptedBatch>,
) -> Result<[RuntimeEventEnvelope; 2], StoreError> {
    let RuntimeEvent::AttemptStarted { attempt_id } = &attempt.event else {
        return Err(storage_identity());
    };
    if !matches!(turn.event, RuntimeEvent::TurnStarted)
        || attempt.attempt_id.as_ref() != Some(attempt_id)
        || turn.attempt_id.as_ref() != Some(attempt_id)
        || attempt.turn_id.is_some()
        || turn.turn_id.as_ref().map(rustx_identity::TurnId::as_str) != Some("1")
        || attempt.conversation_id != turn.conversation_id
    {
        return Err(storage_identity());
    }
    #[cfg(any(test, feature = "test-hooks"))]
    if Session::consume(&store.fail_event_remaining) {
        return Err(storage("fault injected: event commit"));
    }
    process_death::reach_event("before:event", &attempt.event);
    let mut attempt = tail.stage(store, transaction, attempt, Append::Batched)?;
    process_death::reach("during:commit_attempt_first_turn");
    process_death::reach_event("before:event", &turn.event);
    let mut turn = tail.stage(store, transaction, turn, Append::Batched)?;
    super::work::start(transaction, tail, &attempt.event, "prepare", batch)?;
    let receipt = observation_receipt::attempt_first_turn(
        transaction,
        tail,
        (&attempt.event, attempt.witness.as_ref()),
        (&turn.event, turn.witness.as_ref()),
    )
    .map(EphemeralObservation::new);
    attempt.event.observation.clone_from(&receipt);
    turn.event.observation = receipt;
    Ok([attempt.event, turn.event])
}

fn storage_identity() -> StoreError {
    StoreError::InvalidReference(
        "attempt admission requires its matching AttemptStarted and first TurnStarted".into(),
    )
}

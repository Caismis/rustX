use super::*;
use crate::sqlite::test_support::{append_completed_turns, store};
use crate::{CanonicalStore, ProjectionStore};

#[test]
fn selected_attempt_matches_frozen_tool_response_and_excludes_truncated_closing() {
    let store = store();
    append_completed_turns(&store, 0, 2, true);
    let cut = store
        .read_lineage_cut(store.load_head().unwrap().revision)
        .unwrap();
    let mut expected = cut.turns[0].clone();
    expected.execution = None;
    let attempt = &expected.id.attempt_id;
    let retained = cut.canonical.len() as u64;
    let connection = store.lock().unwrap();
    let read = |ledger| {
        selected_attempt(
            &connection,
            &cut.conversation_id,
            attempt,
            cut.read_cut.journal,
            ledger,
        )
        .unwrap()
    };
    let (turn, response) = read(retained);
    assert_eq!(turn.as_ref(), Some(&expected));
    assert_eq!(response.as_ref(), Some(&cut.completed_responses[0]));
    assert_eq!(
        response.unwrap().retry_message_id.as_ref(),
        Some(cut.canonical[0].id())
    );
    let (turn, response) = read(3);
    let partial = turn.unwrap();
    assert_eq!(
        partial.process_message_ids,
        expected.process_message_ids[..1]
    );
    assert_eq!(partial.outcome, InheritedTurnOutcome::Completed);
    assert_eq!(response, None);
    assert_eq!(read(1), (None, None));
}

#[test]
fn selected_attempt_matches_original_retry_after_steering_at_frozen_journal() {
    use crate::InboxStore;
    use crate::sqlite::test_support::{draft, response_complete, response_message, response_start};
    let store = store();
    let opening = store.accept_inbound(draft("opening")).unwrap();
    store.adopt_pending_batch(opening.sequence, None).unwrap();
    let attempt = response_start(&store, "test");
    response_message(&store, &attempt, "first");
    let frozen = store.event_high_watermark().unwrap();
    let steering = store.accept_inbound(draft("steering")).unwrap();
    store
        .adopt_pending_batch(steering.sequence, Some(attempt.clone()))
        .unwrap();
    response_message(&store, &attempt, "last");
    response_complete(&store, &attempt);
    let cut = store
        .read_lineage_cut(store.load_head().unwrap().revision)
        .unwrap();
    let connection = store.lock().unwrap();
    let read = |through| {
        selected_attempt(&connection, &cut.conversation_id, &attempt, through, 4).unwrap()
    };
    let (turn, response) = read(frozen);
    let turn = turn.unwrap();
    assert_eq!(turn.outcome, InheritedTurnOutcome::IncompleteAtCut);
    assert_eq!(turn.process_message_ids, [MessageId::new("first")]);
    assert_eq!(response, None);
    let response = read(cut.read_cut.journal).1.unwrap();
    assert_eq!(
        response.retry_message_id.as_ref(),
        Some(cut.canonical[0].id())
    );
    assert_eq!(response, cut.completed_responses[0]);
}

#[test]
fn selected_attempt_matches_only_retained_terminal_predecessor() {
    use crate::sqlite::test_support::{draft, envelope, response_start};
    use crate::{InboxStore, JournalStore};
    let store = store();
    let accepted = store.accept_inbound(draft("opening")).unwrap();
    store.adopt_pending_batch(accepted.sequence, None).unwrap();
    let attempt = response_start(&store, "timeout");
    let end = store
        .append_event(envelope(
            &store.conversation_id,
            "timeout",
            Some(attempt.clone()),
            RuntimeEvent::AttemptTimedOut {
                attempt_id: attempt.clone(),
            },
        ))
        .unwrap();
    let connection = store.lock().unwrap();
    let read = |ledger| {
        selected_attempt(
            &connection,
            &store.conversation_id,
            &attempt,
            end.sequence,
            ledger,
        )
        .unwrap()
    };
    let (turn, response) = read(1);
    let turn = turn.unwrap();
    assert_eq!(turn.outcome, InheritedTurnOutcome::TimedOut);
    assert!(turn.preceding_message_id.is_some());
    assert_eq!(turn.preceding_message_id, turn.prompt_message_id);
    assert_eq!(response, None);
    assert_eq!(read(0), (None, None));
}

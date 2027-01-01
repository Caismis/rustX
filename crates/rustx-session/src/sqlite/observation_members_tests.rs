use super::members;
use crate::sqlite::{canonical::ledger, query_work, test_support::*};

#[test]
fn assistant_members_use_only_attached_headers_through_each_cut() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "members");
    for n in 1..=4 {
        response_message(&store, &attempt, &format!("reply-{n}"));
    }
    response_complete(&store, &attempt);
    let connection = store.lock().unwrap();
    ledger::take_body_loads();
    query_work::capture(&connection);
    let completed = members(&connection, &attempt, 6).unwrap();
    let work = query_work::finish(&connection);
    assert_eq!(ledger::take_body_loads(), 0);
    assert_eq!(work.values().map(|w| w.calls).sum::<usize>(), 2);
    assert_eq!(work.values().map(|w| w.rows).sum::<usize>(), 6);
    assert!(work.values().all(|w| w.scans + w.sorts + w.automatic == 0));
    assert!(completed.completed_response);
    assert_eq!(completed.message_count, 4);
    assert_eq!(completed.final_message_id.unwrap().as_str(), "reply-4");
    let running = members(&connection, &attempt, 3).unwrap();
    assert!(!running.completed_response);
    assert_eq!(running.message_count, 2);
    assert_eq!(running.final_message_id.unwrap().as_str(), "reply-2");
    assert_eq!(running.first_cursor, completed.first_cursor);
    connection
        .execute(
            "UPDATE entries SET header_json=NULL WHERE message_id='reply-4'",
            [],
        )
        .unwrap();
    assert!(members(&connection, &attempt, 4).is_ok());
    assert!(members(&connection, &attempt, 6).is_err());
}

#[test]
fn tool_member_without_a_start_keeps_its_counts_and_rejects_wrong_identity() {
    let (store, attempt, _, _) = original_tool_before_result();
    let connection = store.lock().unwrap();
    let counts = members(&connection, &attempt, 2).unwrap();
    assert_eq!((counts.message_count, counts.tool_call_count), (1, 1));
    assert!(counts.process.unwrap().started_at.is_none());
    connection.execute("UPDATE entries SET header_json=CAST(json_set(header_json,'$.identity','different') AS BLOB) WHERE message_id IS NOT NULL", []).unwrap();
    assert!(members(&connection, &attempt, 2).is_err());
}

#[test]
fn page_checks_its_own_message_and_only_the_referenced_prompt() {
    let store = store();
    store.initialize(&[]).unwrap();
    append_completed_turns(&store, 0, 2, false);
    let connection = store.lock().unwrap();
    let read = |through| {
        super::page(
            &connection,
            &["response-frontier-0"].into(),
            through,
            None,
            |_| Ok(()),
        )
    };
    let (sequence, position): (u64, u64) = connection.query_row(
        "SELECT wire_sequence,observation_turn_prompt FROM entries WHERE attempt_id='response-frontier-0' AND observation_turn_prompt IS NOT NULL",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    let retry = || {
        read(999)
            .unwrap()
            .remove("response-frontier-0")
            .unwrap()
            .1
            .retry
    };
    assert!(retry().unwrap().1.is_some());
    connection.execute("UPDATE entries SET header_json=CAST(json_remove(header_json,'$.identity') AS BLOB) WHERE message_ordinal=?1", [position]).unwrap();
    assert_eq!(retry(), Some((position, None)));
    connection
        .execute(
            "UPDATE entries SET header_json=NULL WHERE message_ordinal=?1",
            [position],
        )
        .unwrap();
    assert!(read(sequence - 1).is_ok());
    assert!(read(sequence).is_err());
    assert!(
        super::page(
            &connection,
            &["response-frontier-1"].into(),
            999,
            None,
            |_| Ok(())
        )
        .is_ok()
    );
}

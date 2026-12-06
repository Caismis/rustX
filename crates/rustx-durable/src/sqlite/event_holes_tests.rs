//! SQLite maintains the sparse Turn hole index as the owning row changes.
use super::{Connection, SqliteConversationStore, params};
use crate::sqlite::statements::FixedStatements;
use rustx_types::runtime::identity::ConversationId;

const HAS_HOLE: &str = "SELECT EXISTS(SELECT 1 FROM entries INDEXED BY entries_journal_owner_holes_idx WHERE observation_owner_holes>0 AND wire_sequence>?1 AND wire_sequence<=?2)";

fn insert(connection: &Connection, sequence: u64, required: bool, present: bool) {
    connection.execute_cached(
        "INSERT INTO entries(wire_sequence,event_id,conversation_id,event_timestamp,event_json,observation_turn_required,observation_turn_header,position,context,kind,at) VALUES(?1,?2,(SELECT conversation_id FROM rustx_store WHERE id=1),'time','{}',?3,CASE WHEN ?4 THEN x'00' END,(SELECT coalesce(max(position),0) FROM entries)+?1,0,'test_journal',0)",
        params![sequence, format!("event-{sequence}"), required, present],
    ).unwrap();
}

fn has_hole(connection: &Connection, after: u64, through: u64) -> bool {
    connection
        .query_row_cached(HAS_HOLE, params![after, through], |row| row.get(0))
        .unwrap()
}

#[test]
fn turn_holes_respect_the_historical_range_and_owning_event() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    let connection = store.lock().unwrap();
    insert(&connection, 1, false, false);
    insert(&connection, 2, true, true);
    insert(&connection, 3, true, false);
    assert!(!has_hole(&connection, 0, 2));
    assert!(has_hole(&connection, 0, 3));
    assert!(has_hole(&connection, 2, 3));
    assert!(!has_hole(&connection, 3, 3));
}

#[test]
fn optional_update_and_rollback_recalculate_turn_holes() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    let connection = store.lock().unwrap();
    insert(&connection, 1, true, true);
    connection.execute_batch("SAVEPOINT failed_layout").unwrap();
    connection
        .execute(
            "UPDATE entries SET observation_turn_header=NULL WHERE wire_sequence=1",
            [],
        )
        .unwrap();
    assert!(has_hole(&connection, 0, 1));
    connection
        .execute_batch("ROLLBACK TO failed_layout; RELEASE failed_layout")
        .unwrap();
    assert!(!has_hole(&connection, 0, 1));
}

#[test]
fn completed_turn_history_does_not_expand_a_bounded_negative_probe() {
    use rusqlite::StatementStatus;
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    let connection = store.lock().unwrap();
    for sequence in 1..=4096 {
        insert(&connection, sequence, true, true);
    }
    insert(&connection, 4097, true, false);
    let mut statement = connection.prepare(HAS_HOLE).unwrap();
    for (after, through, expected) in [(0, 4096, false), (0, 4097, true), (4097, 4097, false)] {
        let actual: bool = statement
            .query_row(params![after, through], |row| row.get(0))
            .unwrap();
        assert_eq!(actual, expected);
        assert_eq!(statement.reset_status(StatementStatus::FullscanStep), 0);
        assert!(statement.reset_status(StatementStatus::VmStep) < 200);
    }
}

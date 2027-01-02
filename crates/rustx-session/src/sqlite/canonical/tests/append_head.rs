use crate::sqlite::canonical::ledger::*;
use crate::sqlite::test_support::*;
use crate::sqlite::*;

use rustx_identity::MessageId;

#[test]
fn append_frontier_matches_materialized_head_with_sparse_positions() {
    let store = store();
    store
        .initialize(&[user_message("a", "A"), user_message("b", "B")])
        .unwrap();
    let connection = store.conn.lock().unwrap();
    connection.execute_batch("PRAGMA foreign_keys=OFF; UPDATE entries SET message_ordinal=7,record=json_set(record,'$.message_ordinal',7) WHERE message_ordinal=2; PRAGMA foreign_keys=ON").unwrap();
    connection
        .execute(
            "UPDATE conversations SET record=json_set(record,'$.surface_revision',7) WHERE rowid=1",
            [],
        )
        .unwrap();
    let full = load_head(&connection).unwrap();
    assert_eq!(
        validate_head(&connection, &store.conn).unwrap(),
        full.revision
    );
    assert_eq!(
        full.active_message_ids,
        vec![MessageId::new("a"), MessageId::new("b")]
    );
    drop(connection);
    store.append_canonical(&user_message("c", "C")).unwrap();
    store.append_canonical(&user_message("d", "D")).unwrap();
    let head = load_head(&store.conn.lock().unwrap()).unwrap();
    assert_eq!(head.revision.get(), 9);
    assert_eq!(
        head.active_message_ids,
        ["a", "b", "c", "d"].map(MessageId::new)
    );
}

#[test]
fn append_frontier_crosses_8192_without_losing_identities() {
    let store = store();
    store.initialize(&[]).unwrap();
    {
        let connection = store.conn.lock().unwrap();
        connection.execute_batch("WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<8192) INSERT INTO entries(wire_conversation_id,id,context,kind,at,message_ordinal,message_id,record) SELECT s.key,n,1,'message',0,n,printf('id-%d',n),json_object('id',printf('id-%d',n),'message_ordinal',n,'message',json('{}')) FROM ids CROSS JOIN conversations s WHERE s.rowid=1; UPDATE conversations SET record=json_set(record,'$.surface_revision',8192) WHERE rowid=1").unwrap();
        assert_eq!(
            load_head(&connection).unwrap().active_message_ids.len(),
            8192
        );
        assert_eq!(validate_head(&connection, &store.conn).unwrap().get(), 8192);
    }
    for id in ["last", "excess"] {
        store.append_canonical(&user_message(id, id)).unwrap();
    }
    let connection = store.conn.lock().unwrap();
    let ids = load_head(&connection).unwrap().active_message_ids;
    assert!(
        crate::sqlite::canonical::ledger::active_owner(&connection, &MessageId::new("excess"))
            .unwrap()
    );
    assert!(
        !crate::sqlite::canonical::ledger::active_owner(&connection, &MessageId::new("absent"))
            .unwrap()
    );
    assert_eq!(ids.len(), 8194);
    assert_eq!(ids[0].as_str(), "id-1");
    assert_eq!(ids[8193].as_str(), "excess");
    assert_eq!(validate_head(&connection, &store.conn).unwrap().get(), 8194);
    assert_eq!(
        connection
            .query_row(
                "SELECT (record->>'$.surface_revision') FROM conversations",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        8194
    );
}

#[test]
fn missing_surface_head_is_rejected_without_repair() {
    let store = store();
    store.initialize(&[user_message("existing", "X")]).unwrap();
    store.conn.lock().unwrap().execute_batch(
            "PRAGMA ignore_check_constraints=ON; UPDATE conversations SET record=json_remove(record,'$.surface_revision') WHERE rowid=1; PRAGMA ignore_check_constraints=OFF"
        ).unwrap();
    assert!(store.load_head().is_err());
    assert!(store.append_canonical(&user_message("a", "A")).is_err());
    let connection = store.conn.lock().unwrap();
    assert!(reading::cut(&connection, &store.conversation_id).is_err());
    assert!(
        observation::surface_boundaries(
            &connection,
            &store.conversation_id,
            crate::working_set::SurfaceRevision::new(0),
            0,
            1,
        )
        .is_err()
    );
    let incomplete: bool = connection
        .query_row(
            "SELECT (record->>'$.surface_revision') IS NULL FROM conversations WHERE rowid=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(incomplete, "corrupt head was silently repaired");
}

#[test]
fn empty_surface_readers_accept_both_initialization_states() {
    for initialized in [false, true] {
        let store = store();
        if initialized {
            store.initialize(&[]).unwrap();
        }
        let connection = store.conn.lock().unwrap();
        assert_eq!(
            reading::cut(&connection, &store.conversation_id)
                .unwrap()
                .surface_revision
                .get(),
            0
        );
        assert_eq!(
            observation::surface_boundaries(
                &connection,
                &store.conversation_id,
                crate::working_set::SurfaceRevision::new(0),
                0,
                1,
            )
            .unwrap()
            .total,
            0
        );
    }
}

#[test]
fn duplicate_in_a_batch_leaves_the_previous_head_usable() {
    let store = store();
    store.initialize(&[user_message("a", "before")]).unwrap();
    let before = store.load_head().unwrap();
    assert!(
        store
            .append_canonical_batch(&[user_message("b", "new"), user_message("a", "duplicate")])
            .is_err()
    );
    assert_eq!(store.load_head().unwrap(), before);
    store.append_canonical(&user_message("b", "after")).unwrap();
    assert_eq!(store.load_canonical().unwrap().len(), 2);
}

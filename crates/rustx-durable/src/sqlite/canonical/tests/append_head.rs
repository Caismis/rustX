//! Canonical ledger, surface, and transcript regressions: append head.

use crate::sqlite::canonical::ledger::*;
use crate::sqlite::test_support::*;
use crate::sqlite::*;
use crate::{CanonicalStore, ProjectionStore};
use crate::{ConversationStore, ConversationStoreError};
use rusqlite::{Connection, TransactionBehavior};
use rustx_types::runtime::identity::{ConversationId, MessageId};

#[test]
fn append_frontier_matches_materialized_head_with_sparse_positions() {
    let store = store();
    store
        .initialize(&[user_message("a", "A"), user_message("b", "B")])
        .unwrap();
    let connection = store.conn.lock().unwrap();
    connection.execute_batch("PRAGMA foreign_keys=OFF; UPDATE entries SET record=json_set(record,'$.message_ordinal',7) WHERE message_ordinal=2; PRAGMA foreign_keys=ON").unwrap();
    connection
        .execute(
            "UPDATE conversations SET record=json_set(record,'$.surface_revision',7) WHERE rowid=1",
            [],
        )
        .unwrap();
    let full = load_head(&connection).unwrap();
    assert_eq!(
        append_head(&connection).unwrap(),
        (full.revision, full.compaction_generation)
    );
    assert_eq!(
        full.active_message_ids,
        vec![MessageId::new("a"), MessageId::new("b")]
    );
    drop(connection);
    append_validation::take_work();
    store.append_canonical(&user_message("c", "C")).unwrap();
    store.append_canonical(&user_message("d", "D")).unwrap();
    assert_eq!(append_validation::take_work(), (1, 1));
    let head = load_head(&store.conn.lock().unwrap()).unwrap();
    assert_eq!(head.revision.get(), 9);
    assert_eq!(
        head.active_message_ids,
        ["a", "b", "c", "d"].map(MessageId::new)
    );
}

#[test]
fn append_frontier_rejects_corrupt_identity_bytes_and_rolls_back() {
    for expression in [
        "replace(hex(zeroblob(4097)),'00','x')",
        "NULL",
        "CAST(x'ff' AS TEXT)",
    ] {
        let store = store();
        store.initialize(&[user_message("a", "A")]).unwrap();
        {
            let connection = store.conn.lock().unwrap();
            connection.execute_batch(&format!("PRAGMA foreign_keys=OFF; UPDATE entries SET record=json_set(record,'$.id',{expression}); PRAGMA foreign_keys=ON")).unwrap();
            assert!(load_head(&connection).is_err(), "{expression}");
            assert!(append_head(&connection).is_err(), "{expression}");
        }
        assert!(store.append_canonical(&user_message("b", "B")).is_err());
        let connection = store.conn.lock().unwrap();
        let counts: (i64,i64,i64) = connection.query_row("SELECT (SELECT COUNT(message_ordinal) FROM entries),(SELECT count(*) FROM entries WHERE kind='message'),(SELECT (record->>'$.surface_revision') FROM conversations)", [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!(counts, (1, 1, 1));
    }
}

#[test]
fn append_frontier_crosses_8192_without_losing_identities() {
    let store = store();
    store.initialize(&[]).unwrap();
    {
        let connection = store.conn.lock().unwrap();
        connection.execute_batch("WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<8192) INSERT INTO entries(wire_conversation_id,id,context,kind,at,record) SELECT s.key,n,1,'message',0,json_object('id',printf('id-%d',n),'message_ordinal',n,'surface_revision',n,'message',json('{}')) FROM ids CROSS JOIN conversations s WHERE s.rowid=1; UPDATE conversations SET record=json_set(record,'$.surface_revision',8192) WHERE rowid=1").unwrap();
        assert_eq!(
            load_head(&connection).unwrap().active_message_ids.len(),
            8192
        );
        assert_eq!(append_head(&connection).unwrap().0.get(), 8192);
    }
    for id in ["last", "excess"] {
        store.append_canonical(&user_message(id, id)).unwrap();
    }
    let pending = ["retired", "id-8192", "excess", "id-2"].map(MessageId::new);
    assert_eq!(
        store.recovery_order(pending.into_iter().collect()).unwrap(),
        ["id-2", "id-8192", "excess", "retired"].map(MessageId::new)
    );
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
    assert_eq!(append_head(&connection).unwrap().0.get(), 8194);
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
fn append_frontier_retains_inconsistent_revision_rejection() {
    let store = store();
    store.initialize(&[user_message("a", "A")]).unwrap();
    {
        let connection = store.conn.lock().unwrap();
        connection
            .execute("UPDATE conversations SET record=json_set(record,'$.surface_revision',2) WHERE rowid=1", [])
            .unwrap();
        assert!(load_head(&connection).is_err());
        assert!(append_head(&connection).is_err());
    }
    assert!(store.append_canonical(&user_message("b", "B")).is_err());
    assert!(!ledger_message_exists(&store.conn.lock().unwrap(), &MessageId::new("b")).unwrap());
}

#[test]
fn append_certificate_reuses_only_committed_validation() {
    let store = store();
    store.initialize(&[]).unwrap();
    append_validation::take_work();
    store.append_canonical(&user_message("a", "A")).unwrap();
    assert_eq!(append_validation::take_work(), (1, 0));
    assert!(store.conn.append_validation.has_certificate());
    store
        .append_canonical_batch(&[user_message("b", "B"), user_message("c", "C")])
        .unwrap();
    assert_eq!(append_validation::take_work(), (0, 2));
    assert!(store.conn.append_validation.has_certificate());
    assert!(
        store
            .append_canonical_batch(&[user_message("d", "D"), user_message("c", "duplicate")])
            .is_err()
    );
    assert_eq!(append_validation::take_work(), (0, 2));
    assert!(!store.conn.append_validation.has_certificate());
    assert!(!ledger_message_exists(&store.conn.lock().unwrap(), &MessageId::new("d")).unwrap());
    store.append_canonical(&user_message("e", "E")).unwrap();
    assert_eq!(append_validation::take_work(), (1, 0));
    assert_eq!(
        load_head(&store.conn.lock().unwrap())
            .unwrap()
            .active_message_ids,
        ["a", "b", "c", "e"].map(MessageId::new)
    );
}

#[test]
fn append_certificate_tracks_identity_mutation_and_ignores_derived_columns() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.append_canonical(&user_message("a", "A")).unwrap();
    append_validation::take_work();
    store
        .conn
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET opening_preview='derived' WHERE message_id='a'",
            [],
        )
        .unwrap();
    store.append_canonical(&user_message("b", "B")).unwrap();
    assert_eq!(append_validation::take_work(), (0, 1));
    store.conn.lock().unwrap().execute_batch("PRAGMA foreign_keys=OFF; UPDATE entries SET record=json_set(record,'$.id',CAST(x'ff' AS TEXT)) WHERE message_id='a'; PRAGMA foreign_keys=ON").unwrap();
    assert!(store.append_canonical(&user_message("c", "C")).is_err());
    assert_eq!(append_validation::take_work(), (1, 0));
    assert!(!store.conn.append_validation.has_certificate());
    assert!(load_head(&store.conn.lock().unwrap()).is_err());
}

#[test]
fn partial_surface_head_is_rejected_without_repair() {
    for field in ["surface_revision", "surface_generation"] {
        let store = store();
        store.initialize(&[user_message("existing", "X")]).unwrap();
        store.conn.lock().unwrap().execute_batch(&format!(
            "PRAGMA ignore_check_constraints=ON; UPDATE conversations SET record=json_remove(record,'$.{field}') WHERE rowid=1; PRAGMA ignore_check_constraints=OFF"
        )).unwrap();
        assert!(store.load_head().is_err());
        assert!(store.append_canonical(&user_message("a", "A")).is_err());
        let connection = store.conn.lock().unwrap();
        assert!(reading::cut(&connection, &store.conversation_id).is_err());
        assert!(
            observation::surface_boundaries(
                &connection,
                rustx_conversation::SurfaceRevision::new(0),
                0,
                1,
            )
            .is_err()
        );
        let incomplete: bool = connection.query_row(
            "SELECT ((record->>'$.surface_revision') IS NULL)!=((record->>'$.surface_generation') IS NULL) FROM conversations WHERE rowid=1",
            [], |row| row.get(0),
        ).unwrap();
        assert!(incomplete, "corrupt head was silently repaired");
    }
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
                rustx_conversation::SurfaceRevision::new(0),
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
fn append_certificate_tracks_surface_columns_on_the_store_root() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.append_canonical(&user_message("a", "A")).unwrap();
    append_validation::take_work();
    store.conn.lock().unwrap().execute(
        "UPDATE conversations SET record=json_set(record,'$.mutation',(record->>'$.mutation')+1) WHERE rowid=1", [],
    ).unwrap();
    store.append_canonical(&user_message("b", "B")).unwrap();
    assert_eq!(append_validation::take_work(), (0, 1));
    store.conn.lock().unwrap().execute_batch(
        "UPDATE conversations SET record=json_set(record,'$.surface_generation',1) WHERE rowid=1;          UPDATE conversations SET record=json_set(record,'$.surface_generation',0) WHERE rowid=1",
    ).unwrap();
    store.append_canonical(&user_message("c", "C")).unwrap();
    assert_eq!(append_validation::take_work(), (1, 0));
}

#[test]
fn journal_frontier_updates_preserve_append_certificate() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.append_canonical(&user_message("a", "A")).unwrap();
    append_validation::take_work();
    crate::sqlite::test_support::response_start(&store, "certificate");
    store.append_canonical(&user_message("b", "B")).unwrap();
    assert_eq!(append_validation::take_work(), (0, 1));
}

#[test]
fn append_certificate_epoch_exhaustion_fails_closed() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.append_canonical(&user_message("a", "A")).unwrap();
    append_validation::take_work();
    store.conn.append_validation.exhaust_epoch();
    for id in ["b", "c"] {
        store.append_canonical(&user_message(id, id)).unwrap();
        assert_eq!(append_validation::take_work(), (1, 0));
        assert!(!store.conn.append_validation.has_certificate());
    }
}

#[test]
fn append_certificate_preserves_new_identity_error_timing() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.append_canonical(&user_message("a", "A")).unwrap();
    append_validation::take_work();
    let wide = "w".repeat(4097);
    store
        .append_canonical(&user_message(&wide, "wide"))
        .unwrap();
    assert_eq!(append_validation::take_work(), (0, 1));
    assert!(!store.conn.append_validation.has_certificate());
    assert!(store.append_canonical(&user_message("b", "B")).is_err());
    assert_eq!(append_validation::take_work(), (1, 0));
    assert!(ledger_message_exists(&store.conn.lock().unwrap(), &MessageId::new(wide)).unwrap());
}

#[test]
fn append_certificate_checks_external_writers_and_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("external.sqlite");
    let id = ConversationId::generate();
    let store = SqliteConversationStore::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    store.append_canonical(&user_message("a", "A")).unwrap();
    append_validation::take_work();
    let external = Connection::open(&path).unwrap();
    external
        .execute("UPDATE entries SET opening_preview='external'", [])
        .unwrap();
    store.append_canonical(&user_message("b", "B")).unwrap();
    assert_eq!(append_validation::take_work(), (1, 0));
    store.append_canonical(&user_message("c", "C")).unwrap();
    assert_eq!(append_validation::take_work(), (0, 1));
    // A writer between COMMIT and seating is detected inside the next TX.
    let mut connection = store.conn.lock().unwrap();
    let mut validation = append_validation::Batch::begin(&store.conn.append_validation);
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    validation
        .append(&transaction, &user_message("d", "D"), None)
        .unwrap();
    transaction.commit().unwrap();
    external
        .execute(
            "UPDATE entries SET opening_preview='between commit and seat'",
            [],
        )
        .unwrap();
    validation.committed(&connection);
    drop(connection);
    assert_eq!(append_validation::take_work(), (0, 1));
    store.append_canonical(&user_message("e", "E")).unwrap();
    assert_eq!(append_validation::take_work(), (1, 0));
    drop(external);
    drop(store);
    let reopened = SqliteConversationStore::open(id, &path).unwrap();
    reopened.append_canonical(&user_message("f", "F")).unwrap();
    assert_eq!(append_validation::take_work(), (1, 0));
}

#[test]
fn append_certificate_checks_schema_versions() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.append_canonical(&user_message("a", "A")).unwrap();
    append_validation::take_work();
    store
        .conn
        .lock()
        .unwrap()
        .execute_batch("CREATE TEMP TABLE certificate_temp(value TEXT)")
        .unwrap();
    store.append_canonical(&user_message("b", "B")).unwrap();
    assert_eq!(append_validation::take_work(), (1, 0));
    store.append_canonical(&user_message("c", "C")).unwrap();
    assert_eq!(append_validation::take_work(), (0, 1));
    store
        .conn
        .lock()
        .unwrap()
        .execute_batch("CREATE TABLE certificate_main(value TEXT)")
        .unwrap();
    for id in ["d", "e"] {
        store.append_canonical(&user_message(id, id)).unwrap();
        assert_eq!(append_validation::take_work(), (1, 0));
        assert!(!store.conn.append_validation.has_certificate());
    }
}

#[test]
fn append_certificate_rechecks_schema_and_mutations_inside_batch() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.append_canonical(&user_message("a", "A")).unwrap();
    append_validation::take_work();
    let mut connection = store.conn.lock().unwrap();
    connection.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
    let mut validation = append_validation::Batch::begin(&store.conn.append_validation);
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    validation
        .append(&transaction, &user_message("b", "B"), None)
        .unwrap();
    assert_eq!(append_validation::take_work(), (0, 1));
    assert!(!store.conn.append_validation.has_certificate());
    transaction
        .execute_batch("CREATE TEMP TABLE certificate_batch(value TEXT)")
        .unwrap();
    validation
        .append(&transaction, &user_message("c", "C"), None)
        .unwrap();
    assert_eq!(append_validation::take_work(), (1, 0));
    transaction
        .execute("DELETE FROM entries WHERE message_id='a'", [])
        .unwrap();
    validation
        .append(&transaction, &user_message("d", "D"), None)
        .unwrap();
    assert_eq!(append_validation::take_work(), (1, 0));
    transaction.rollback().unwrap();
    validation.committed(&connection);
    assert!(
        !store.conn.append_validation.has_certificate(),
        "rollback epoch prevents seating provisional evidence"
    );
    assert_eq!(
        load_head(&connection).unwrap().active_message_ids,
        vec![MessageId::new("a")]
    );
}

#[test]
fn append_certificate_rejects_trigger_changed_identity_on_next_append() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.append_canonical(&user_message("a", "A")).unwrap();
    store.conn.lock().unwrap().execute_batch("PRAGMA foreign_keys=OFF; CREATE TEMP TRIGGER corrupt_certificate_identity AFTER INSERT ON main.entries WHEN new.message_id='b' BEGIN UPDATE entries SET record=json_set(record,'$.id',CAST(x'ff' AS TEXT)) WHERE message_id='a'; END").unwrap();
    append_validation::take_work();
    store.append_canonical(&user_message("b", "B")).unwrap();
    assert_eq!(append_validation::take_work(), (1, 0));
    assert!(!store.conn.append_validation.has_certificate());
    assert!(store.append_canonical(&user_message("c", "C")).is_err());
    assert_eq!(append_validation::take_work(), (1, 0));
}

#[test]
fn append_certificate_preserves_checkpoint_original_dependencies() {
    use crate::sqlite::test_support::{checkpoint_commit_fixture, checkpoint_fixture};
    use rustx_types::context::checkpoint::{CheckpointItem, CheckpointMessage};
    let store = store();
    let original = user_message("a", "A");
    store
        .initialize(&[original.clone(), user_message("b", "B")])
        .unwrap();
    store.append_canonical(&user_message("c", "C")).unwrap();
    append_validation::take_work();
    let mut candidate = checkpoint_fixture(&store, "certificate-checkpoint", 1, "unused");
    // The candidate covers the full current frontier; select only Original a.
    assert_eq!(candidate.base_frontier.0, 3);
    candidate.summary_metadata = None;
    candidate.items = vec![CheckpointItem {
        message: CheckpointMessage::Original(
            rustx_types::model::projected::CanonicalMessageRef::of(
                store.conversation_id(),
                &original,
            ),
        ),
        call_sources: vec![],
        result_call: None,
    }]
    .try_into()
    .unwrap();
    store
        .commit_projection(checkpoint_commit_fixture(&store, candidate, None))
        .unwrap();
    store.append_canonical(&user_message("d", "D")).unwrap();
    assert_eq!(append_validation::take_work(), (1, 0));
    store.append_canonical(&user_message("e", "E")).unwrap();
    assert_eq!(append_validation::take_work(), (0, 1));
    assert_eq!(
        load_head(&store.conn.lock().unwrap())
            .unwrap()
            .active_message_ids,
        ["a", "d", "e"].map(MessageId::new)
    );
    store.conn.lock().unwrap().execute_batch("PRAGMA foreign_keys=OFF; DELETE FROM entries WHERE message_id='a'; PRAGMA foreign_keys=ON").unwrap();
    assert!(store.append_canonical(&user_message("f", "F")).is_err());
    assert!(!store.conn.append_validation.has_certificate());
    assert!(!ledger_message_exists(&store.conn.lock().unwrap(), &MessageId::new("f")).unwrap());
}

#[test]
fn append_certificate_does_not_certify_trigger_replacement() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.append_canonical(&user_message("a", "A")).unwrap();
    let mut connection = store.conn.lock().unwrap();
    connection.execute_batch("PRAGMA foreign_keys=OFF; CREATE TEMP TRIGGER replace_certificate_identity BEFORE INSERT ON main.entries WHEN new.message_id='b' BEGIN UPDATE entries SET record=json_set(record,'$.id',CAST(x'ff' AS TEXT)) WHERE message_id='a'; INSERT INTO entries(wire_conversation_id,id,context,kind,at,record) VALUES(new.wire_conversation_id,new.position,new.context,new.kind,new.at,new.record); SELECT RAISE(IGNORE); END").unwrap();
    append_validation::take_work();
    let mut validation = append_validation::Batch::begin(&store.conn.append_validation);
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    // Exercise the native writer directly: optional receipt construction must
    // not hide a certificate error behind an unrelated malformed-ID rejection.
    validation
        .append(&transaction, &user_message("b", "B"), None)
        .unwrap();
    transaction.commit().unwrap();
    validation.committed(&connection);
    assert!(!store.conn.append_validation.has_certificate());
    drop(connection);
    assert!(store.append_canonical(&user_message("c", "C")).is_err());
    assert_eq!(append_validation::take_work(), (2, 0));
}

#[test]
fn read_only_rollback_preserves_committed_append_proof_but_write_rollback_fences_it() {
    let store = store();
    store.initialize(&[]).unwrap();
    store
        .append_canonical(&user_message("before-read", "A"))
        .unwrap();
    append_validation::take_work();
    for i in 0..3 {
        {
            let connection = store.lock().unwrap();
            let transaction = connection.unchecked_transaction().unwrap();
            let count: u64 = transaction
                .query_row("SELECT COUNT(message_ordinal) FROM entries", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, i + 1);
            // Native readers drop their read transaction, which runs ROLLBACK.
        }
        store
            .append_canonical(&user_message(&format!("after-read-{i}"), "B"))
            .unwrap();
    }
    assert_eq!(append_validation::take_work(), (0, 3));
    {
        let connection = store.lock().unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        let mut batch = append_validation::Batch::begin(&store.conn.append_validation);
        batch
            .append(&transaction, &user_message("not-committed", "ghost"), None)
            .unwrap();
        transaction.rollback().unwrap();
        // Even an accidental publication after rollback cannot seat the batch.
        batch.committed(&connection);
    }
    append_validation::take_work();
    store
        .append_canonical(&user_message("after-write-rollback", "C"))
        .unwrap();
    assert_eq!(append_validation::take_work(), (1, 0));
    assert_eq!(store.load_head().unwrap().active_message_ids.len(), 5);
}

fn identity_frontier(store: &SqliteConversationStore) -> (i64, i64) {
    store
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT (record->>'$.identity_through'),(record->>'$.identity_count') FROM conversations WHERE rowid=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
}

#[test]
fn the_identity_frontier_advances_with_each_validated_append() {
    let store = store();
    store
        .initialize(&[user_message("a", "A"), user_message("b", "B")])
        .unwrap();
    // Seeded identities are validated by the first native append.
    store.append_canonical(&user_message("c", "C")).unwrap();
    assert_eq!(identity_frontier(&store), (3, 3));
    store.append_canonical(&user_message("d", "D")).unwrap();
    assert_eq!(identity_frontier(&store), (4, 4));
    // An identity over the bound is admitted but never covered: the next
    // validation still reaches and rejects it.
    store
        .append_canonical(&user_message(&"x".repeat(4097), "oversized"))
        .unwrap();
    assert_eq!(identity_frontier(&store), (4, 4));
    assert!(store.validate_head().is_err());
}

#[test]
fn an_identity_frontier_that_disagrees_with_the_ledger_fails_closed() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.append_canonical(&user_message("a", "A")).unwrap();
    store.append_canonical(&user_message("b", "B")).unwrap();
    store.validate_head().unwrap();
    // A frontier ahead of the Ledger is rejected.
    store
        .conn
        .lock()
        .unwrap()
        .execute(
            "UPDATE conversations SET record=json_set(record,'$.identity_through',9,'$.identity_count',2) WHERE rowid=1",
            [],
        )
        .unwrap();
    assert!(matches!(
        store.validate_head(),
        Err(ConversationStoreError::InvalidReference(_))
    ));
    // An anchor at a missing Ledger position is equally rejected.
    {
        let connection = store.conn.lock().unwrap();
        connection.execute_batch("PRAGMA foreign_keys=OFF; UPDATE entries SET record=json_set(record,'$.message_ordinal',5) WHERE message_ordinal=2; UPDATE conversations SET record=json_set(record,'$.surface_revision',5,'$.identity_through',2,'$.identity_count',2) WHERE rowid=1; PRAGMA foreign_keys=ON").unwrap();
    }
    assert!(matches!(
        store.validate_head(),
        Err(ConversationStoreError::InvalidReference(_))
    ));
}

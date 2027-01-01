use super::*;
use crate::sqlite::bounded_work_tests::freeze_native_input;
use crate::sqlite::query_work::{self, HISTORY_SIZES};
use crate::sqlite::test_support::{
    checkpoint_commit_fixture, checkpoint_fixture, progress_request_snapshot, store, user_message,
};
use chrono::Utc;

#[test]
fn warm_selection_checks_freshness_without_rereading_the_projection() {
    let mut costs = Vec::new();
    for depth in HISTORY_SIZES {
        let store = store();
        store.initialize(&[]).unwrap();
        let messages = (0..depth)
            .map(|i| user_message(&format!("old-{i}"), "text"))
            .collect::<Vec<_>>();
        store.append_canonical_batch(&messages).unwrap();
        let mut snapshot =
            progress_request_snapshot("warm", "1", 0, store.load_head().unwrap().revision, vec![]);
        store.open_request_turn(&snapshot).unwrap();
        store.projected_history().unwrap();
        query_work::capture(&store.lock().unwrap());
        freeze_native_input(&store, &mut snapshot);
        let selection = query_work::finish(&store.lock().unwrap());
        query_work::capture(&store.lock().unwrap());
        store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap();
        let commit = query_work::finish(&store.lock().unwrap());
        let mut cost = (0, 0);
        for queries in [&selection, &commit] {
            for (sql, work) in queries {
                if sql.contains("checkpoint_heads")
                    || sql.contains("projection_completion_idx")
                    || sql.contains("->'$.seed'")
                    || sql == crate::sqlite::reading::CUT_SQL
                {
                    assert_eq!((work.scans, work.sorts, work.automatic), (0, 0, 0));
                    cost.0 += work.calls;
                    cost.1 += work.total_steps;
                }
            }
        }
        println!(
            "warm projection at depth {depth} used {} statements and {} VM steps",
            cost.0, cost.1
        );
        assert_eq!(cost.0, 0);
        assert!(!commit.keys().any(|sql| sql.contains("checkpoint_heads")));
        costs.push(cost);
        assert!(!selection.contains_key(completion_query()));
        assert!(!selection.contains_key(crate::sqlite::reading::CUT_SQL));
        assert!(!commit.contains_key(completion_query()));
        assert!(!commit.keys().any(|sql| sql.contains("->'$.seed'")));
    }
    assert!(costs.iter().all(|cost| *cost == costs[0]), "{costs:?}");
}

#[test]
fn warm_start_rejects_later_compaction_and_damaged_heads() {
    for damage in [false, true] {
        let store = store();
        store.initialize(&[user_message("a", "old")]).unwrap();
        let mut snapshot =
            progress_request_snapshot("warm", "1", 0, store.load_head().unwrap().revision, vec![]);
        freeze_native_input(&store, &mut snapshot);
        store
            .commit_projection(checkpoint_commit_fixture(
                &store,
                checkpoint_fixture(&store, "new", 1, "summary"),
                None,
            ))
            .unwrap();
        if damage {
            store
                .lock()
                .unwrap()
                .execute("UPDATE entries SET context=0,head=NULL WHERE context=3", [])
                .unwrap();
            assert!(store.projected_history().is_err());
        }
        store.open_request_turn(&snapshot).unwrap();
        let before = store.event_high_watermark().unwrap();
        assert!(matches!(
            store.commit_model_turn_start(&[], &snapshot, Utc::now()),
            Err(StoreError::InvalidReference(_))
        ));
        assert_eq!(store.event_high_watermark().unwrap(), before);
    }
}

#[test]
fn selection_version_pins_the_deferred_read_snapshot() {
    let store = store();
    store.initialize(&[]).unwrap();
    let mut guard = store.lock().unwrap();
    let tx = guard.transaction().unwrap();
    assert!(store.conn.selection_version(&tx).unwrap().is_some());
    assert_eq!(
        tx.transaction_state(Some(rusqlite::MAIN_DB)).unwrap(),
        rusqlite::TransactionState::Read
    );
}

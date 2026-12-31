use crate::sqlite::SqliteConversationStore;
use crate::sqlite::test_support::append_completed_turns;
use crate::{CanonicalStore, ObservationStore, ProjectionStore};
use rustx_types::runtime::identity::ConversationId;
use std::time::{Duration, Instant};

fn turn_page_times(turns: usize) -> (Duration, Duration) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let root = SqliteConversationStore::open(ConversationId::generate(), &path).unwrap();
    append_completed_turns(&root, 0, turns, false);
    let cut = root
        .read_lineage_cut(root.load_head().unwrap().revision)
        .unwrap();
    let fork_id = ConversationId::generate();
    SqliteConversationStore::create_fork(
        &path,
        &fork_id,
        &cut,
        cut.whole_prefix(cut.canonical.len()) as u64,
    )
    .unwrap();
    let fork = SqliteConversationStore::open(fork_id, &path).unwrap();

    let measure = |store: &SqliteConversationStore| {
        let start = Instant::now();
        let offset = (turns / 64 - 1) * 64;
        let page = store
            .observation_turns(None, Some(offset as u64), 64)
            .unwrap();
        let elapsed = start.elapsed();
        assert_eq!(page.turns.len(), 64);
        elapsed
    };
    let cold_fork = measure(&fork);
    let cold_root = measure(&root);
    let mut fork_times = [cold_fork, measure(&fork), measure(&fork)];
    let mut root_times = [cold_root, measure(&root), measure(&root)];
    fork_times.sort_unstable();
    root_times.sort_unstable();
    eprintln!(
        "turns={turns} cold fork={cold_fork:?} root={cold_root:?}, median fork={:?} root={:?}",
        fork_times[1], root_times[1]
    );
    assert!(
        cold_fork <= cold_root * 3,
        "first {turns}-turn fork page took {cold_fork:?}, versus {cold_root:?} on the root"
    );
    (fork_times[1], root_times[1])
}

#[test]
#[ignore = "wall-clock benchmark, run separately with --test-threads 1"]
fn tree_fork_turn_pages_stay_close_to_root_cost_as_history_grows() {
    let (small_fork, _) = turn_page_times(100);
    turn_page_times(200);
    let (large_fork, large_root) = turn_page_times(400);
    assert!(
        large_fork <= large_root * 3 && large_fork <= small_fork * 8,
        "400-turn fork page took {large_fork:?}, versus {large_root:?} on the root and \
         {small_fork:?} on a 100-turn fork"
    );
}

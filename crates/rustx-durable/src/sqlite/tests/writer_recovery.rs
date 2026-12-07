//! Recovery of the per-file writer after a write group fails.

use crate::inbox::InboxStore;
use crate::sqlite::SqliteConversationStore;
use crate::sqlite::test_support::draft;
use rustx_types::runtime::identity::ConversationId;

#[test]
fn transient_busy_timeout_does_not_poison_the_session_writer() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let store = SqliteConversationStore::open(ConversationId::generate(), &path).unwrap();
    store.accept_inbound(draft("first")).unwrap();

    // Another process's writer holds the Session file's write lock past the
    // 5 s busy budget (a slow group commit, compaction, or bulk copy).
    let blocker = rusqlite::Connection::open(&path).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let start = std::time::Instant::now();
    let contested = store.accept_inbound(draft("second"));
    let waited = start.elapsed();
    blocker.execute_batch("COMMIT").unwrap();

    let error = contested.expect_err("contention beyond the busy budget must fail the write");
    assert!(error.to_string().contains("database is locked"), "{error}");
    assert!(
        waited.as_secs() >= 5,
        "the writer must first spend its busy budget (waited {waited:?})"
    );

    store
        .accept_inbound(draft("third"))
        .expect("Session writer must recover once contention clears");
}

#[test]
fn rejected_sql_commit_rolls_back_and_the_writer_serves_the_next_group() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let store = SqliteConversationStore::open(ConversationId::generate(), &path).unwrap();
    assert_eq!(
        store.accept_inbound(draft("first")).unwrap().sequence.get(),
        1
    );

    store.lock().unwrap().commit_hook(Some(|| true)).unwrap();
    let rejected = store.accept_inbound(draft("rejected"));
    store
        .lock()
        .unwrap()
        .commit_hook(None::<fn() -> bool>)
        .unwrap();
    let error = rejected.expect_err("SQLite rejected the group commit");
    assert!(error.to_string().contains("constraint"), "{error}");

    // The failed batch must leave its sequence free for the next commit.
    assert_eq!(
        store.accept_inbound(draft("next")).unwrap().sequence.get(),
        2
    );
}

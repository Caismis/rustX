use super::{hash, index, params};
use crate::CanonicalStore;
use crate::SqliteConversationStore;
use rusqlite::types::Value;
use rustx_types::runtime::identity::ConversationId;
use std::sync::atomic::Ordering;

#[test]
fn t08_t12_t19_source_page_numeric_locations_constraints_and_digest_remain_effective() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    store.initialize(&[]).unwrap();
    let connection = store.lock().unwrap();
    let epoch = store.conn.manifest.epoch.load(Ordering::Acquire);
    let original = b"original immutable page";
    let digest = hash(original);
    assert_eq!(
        connection
            .execute(
                "INSERT INTO request_source_pages(hash,bytes) VALUES(?1,?2)",
                params![digest.as_slice(), original.as_slice()],
            )
            .unwrap(),
        1
    );
    let rowid: i64 = connection
        .query_row(
            "SELECT rowid FROM request_source_pages WHERE hash=?1",
            [digest.as_slice()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(rowid > 0);
    let indexes: u64 = connection
        .query_row(
            "SELECT count(*) FROM pragma_index_list('request_source_pages')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(indexes, 0, "numeric append pages have no global hash index");
    assert_eq!(
        connection
            .execute(
                "INSERT OR IGNORE INTO request_source_pages(hash,bytes) VALUES(?1,?2)",
                params![digest.as_slice(), b"different bytes".as_slice()],
            )
            .unwrap(),
        1
    );
    assert_eq!(
        index::load_blob(
            &connection,
            index::BlobRef {
                id: rowid.try_into().unwrap(),
                hash: digest
            }
        )
        .unwrap(),
        original.as_slice()
    );
    for (key, bytes, expected) in invalid_pages() {
        let error = connection
            .execute(
                "INSERT INTO request_source_pages(hash,bytes) VALUES(?1,?2)",
                params![key, bytes],
            )
            .unwrap_err();
        assert_eq!(error.sqlite_error().unwrap().extended_code, expected);
    }
    let boundary = vec![0; 65_536];
    let boundary_hash = index::store_blob(&connection, &boundary).unwrap();
    assert_eq!(
        index::load_blob(&connection, boundary_hash).unwrap(),
        boundary
    );
    let count: u64 = connection
        .query_row("SELECT count(*) FROM request_source_pages", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 3);
    assert_eq!(
        store.conn.manifest.epoch.load(Ordering::Acquire),
        epoch,
        "optional page writes do not certify or invalidate native selection"
    );
}

fn invalid_pages() -> Vec<(Value, Value, i32)> {
    let key = Value::Blob(vec![1; 32]);
    let blob = Value::Blob(vec![2]);
    let check = rusqlite::ffi::SQLITE_CONSTRAINT_CHECK;
    let not_null = rusqlite::ffi::SQLITE_CONSTRAINT_NOTNULL;
    vec![
        (Value::Null, blob.clone(), not_null),
        (Value::Blob(vec![1; 31]), blob.clone(), check),
        (Value::Blob(vec![1; 33]), blob.clone(), check),
        (Value::Text("x".repeat(32)), blob.clone(), check),
        (key.clone(), Value::Null, not_null),
        (key.clone(), Value::Text("[]".into()), check),
        (key, Value::Blob(vec![0; 65_537]), check),
    ]
}

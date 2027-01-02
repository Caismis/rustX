use super::*;

#[test]
fn canonical_event_identities_omit_alias_rows() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("identity.sqlite");
    let store = Session::open(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &path,
    )
    .unwrap();
    for turns in [8, 64] {
        while store.event_high_watermark().unwrap() < turns {
            super::identity_tests::append(&store, "").unwrap();
        }
        let connection = store.lock().unwrap();
        let (rows, explicit_ids, alias_rows): (u64, u64, u64) = connection
            .query_row(
                "SELECT (SELECT count(*) FROM entries WHERE wire_sequence IS NOT NULL),
                        (SELECT count(*) FROM entries WHERE event_id IS NOT NULL),
                        (SELECT count(*) FROM event_aliases)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(rows, turns);
        assert_eq!(explicit_ids, 0);
        assert_eq!(alias_rows, 0);
    }
}

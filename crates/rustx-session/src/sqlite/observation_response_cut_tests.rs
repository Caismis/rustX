fn checked_response(
    store: &Session,
    cut: &ObservationReadCut,
    original: &ViewTranscriptPage,
) -> ViewTranscriptPage {
    let mut oracle = original.clone();
    crate::response_completed::native_oracle_decorate_through(
        store,
        &mut oracle,
        cut.read.journal,
    )
    .unwrap();
    let mut decorated = original.clone();
    crate::response_completed::decorate_through(store, &mut decorated, cut.read.journal)
        .unwrap();
    let mut repeat = original.clone();
    crate::response_completed::decorate_through(store, &mut repeat, cut.read.journal)
        .unwrap();
    assert_eq!(repeat, decorated);
    assert_eq!(decorated, oracle);
    decorated
}

#[test]
fn completed_response_and_transcript_owner_survive_later_journal_append() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "later-journal");
    response_message(&store, &attempt, "later-journal-message");
    response_complete(&store, &attempt);
    let before = store.observation_read_cut().unwrap();
    let original = checked_response(&store, &before, &response_page_at(&store, &before));
    let old = store
        .observation_checkpoint_head(&before, before.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(old.transcript.entries, original.entries);
    assert_eq!(old.transcript_rows.len(), 1);
    response_start(&store, "later-journal-new-journal");
    let after = store.observation_read_cut().unwrap();
    crate::sqlite::query_work::capture(&store.lock().unwrap());
    let current = store
        .observation_checkpoint_head(&after, after.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(response_folds(&store), 1);
    assert_eq!(current.transcript.entries, original.entries);
    assert_eq!(old.transcript_rows, current.transcript_rows);
    assert_response_page_oracle(&store, &after);
}

fn response_at_cut(
    store: &Session,
    cut: &ObservationReadCut,
    original: &ViewTranscriptPage,
) -> Option<ViewTranscriptPage> {
    let mut actual = original.clone();
    let indexed =
        crate::response_completed::decorate_through(store, &mut actual, cut.read.journal);
    let mut expected = original.clone();
    let native =
        crate::response_completed::native_oracle_decorate_through(store, &mut expected, cut.read.journal);
    match (native, indexed) {
        (Ok(()), Ok(())) => {
            assert_eq!(actual, expected);
            Some(actual)
        }
        (Err(expected), Err(actual)) => {
            assert_eq!(
                std::mem::discriminant(&actual),
                std::mem::discriminant(&expected)
            );
            let normalize = |text: String| {
                let Some(start) = text.find("at index: ") else {
                    return text;
                };
                let rest = &text[start + 10..];
                let Some(comma) = rest.find(',') else {
                    return text;
                };
                format!("{}{}", &text[..start], &rest[comma..])
            };
            assert_eq!(normalize(actual.to_string()), normalize(expected.to_string()));
            None
        }
        (expected, actual) => panic!("indexed result {actual:?} differs from native {expected:?}"),
    }
}

#[test]
fn response_cut_revalidates_same_connection_sources_and_survives_rollback() {
    for mutation in [
        "UPDATE entries SET event_json=json_remove(event_json,'$.finish_reason') WHERE kind='attempt_completed'",
        "UPDATE entries SET event_timestamp='not-a-timestamp' WHERE kind='assistant_message_committed'",
        "UPDATE entries SET header_json=CAST(json_set(header_json,'$.role','user') AS BLOB)",
        "UPDATE entries SET transcript_kind=NULL",
        "UPDATE entries SET message_ordinal=2 WHERE message_ordinal IS NOT NULL",
    ] {
        let store = store();
        store.initialize(&[]).unwrap();
        let attempt = response_start(&store, "cache-rewrite");
        response_message(&store, &attempt, "cache-rewrite-message");
        response_complete(&store, &attempt);
        let cut = store.observation_read_cut().unwrap();
        let page = response_page_at(&store, &cut);
        let original = checked_response(&store, &cut, &page);
        {
            let connection = store.lock().unwrap();
            connection
                .execute_batch("SAVEPOINT response_cut_rollback")
                .unwrap();
            assert!(connection.execute(mutation, []).unwrap() > 0, "{mutation}");
            connection
                .execute_batch(
                    "ROLLBACK TO response_cut_rollback; RELEASE response_cut_rollback",
                )
                .unwrap();
        }
        assert_eq!(
            response_at_cut(&store, &cut, &page),
            Some(original.clone())
        );
        checked_response(&store, &cut, &page);
        assert!(store.lock().unwrap().execute(mutation, []).unwrap() > 0);
        let changed = response_at_cut(&store, &cut, &page);
        assert!(
            changed.as_ref() != Some(&original),
            "mutation must affect the response proof: {mutation}"
        );
    }
}

#[test]
fn response_cut_external_write_invalidates_and_reopen_has_no_stale_owner() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("response-cache.sqlite");
    let conversation = ConversationId::generate();
    let writer = Session::open(conversation.clone(), &path).unwrap();
    writer.initialize(&[]).unwrap();
    let attempt = response_start(&writer, "cache-external");
    response_message(&writer, &attempt, "cache-external-message");
    response_complete(&writer, &attempt);
    let reader = Session::open_existing(conversation.clone(), &path).unwrap();
    let cut = reader.observation_read_cut().unwrap();
    let page = response_page_at(&reader, &cut);
    checked_response(&reader, &cut, &page);
    let (sequence, json): (u64, String) = writer.lock().unwrap().query_row(
        "SELECT wire_sequence,event_json FROM entries WHERE kind='attempt_completed'",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    writer
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET event_json=json_remove(event_json,'$.finish_reason') WHERE wire_sequence=?1",
            [sequence],
        )
        .unwrap();
    assert!(response_at_cut(&reader, &cut, &page).is_none());
    writer
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET event_json=?2 WHERE wire_sequence=?1",
            params![sequence, json],
        )
        .unwrap();
    let restored = response_at_cut(&reader, &cut, &page).unwrap();
    drop(reader);
    let reader = Session::open_existing(conversation, &path).unwrap();
    assert_eq!(
        response_at_cut(&reader, &cut, &page),
        Some(restored)
    );
}

#[test]
fn response_cut_validates_statistics_against_the_requested_journal_cut() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "cache-original");
    response_message(&store, &attempt, "cache-message");
    response_complete(&store, &attempt);
    let before = store.observation_read_cut().unwrap();
    let original_page = response_page_at(&store, &before);
    let original = checked_response(&store, &before, &original_page);
    let later = response_start(&store, "cache-later");
    response_complete(&store, &later);
    let after = store.observation_read_cut().unwrap();
    let page = response_page_at(&store, &after);
    response_at_cut(&store, &after, &page).unwrap();
    store.lock().unwrap().execute(
        "UPDATE entries SET event_json=json_remove(event_json,'$.finish_reason') WHERE wire_sequence=?1",
        [after.read.journal],
    ).unwrap();
    assert!(response_at_cut(&store, &after, &page).is_none());
    assert_eq!(response_at_cut(&store, &before, &original_page), Some(original));
}

#[test]
fn response_cut_keeps_separate_native_owners() {
    let store = store();
    store.initialize(&[]).unwrap();
    let old = response_start(&store, "cache-old-owner");
    response_message(&store, &old, "cache-old-message");
    response_complete(&store, &old);
    let before = store.observation_read_cut().unwrap();
    let old_page = response_page_at(&store, &before);
    checked_response(&store, &before, &old_page);
    let later = response_start(&store, "cache-new-owner");
    response_complete(&store, &later);
    let after = store.observation_read_cut().unwrap();
    let page = response_page_at(&store, &after);
    response_at_cut(&store, &after, &page).unwrap();
    store.lock().unwrap().execute(
        "UPDATE entries SET event_json=json_remove(event_json,'$.finish_reason') WHERE wire_sequence=?1",
        [before.read.journal],
    ).unwrap();
    assert!(response_at_cut(&store, &after, &page).is_none());
}

#[test]
fn response_cut_inherited_rewrites_and_schema_changes_keep_native_failure_order() {
    let store = store();
    store
        .initialize_lineage(&member_completed_lineage("cache-inherited-message"))
        .unwrap();
    let cut = store.observation_read_cut().unwrap();
    let page = response_page_at(&store, &cut);
    response_at_cut(&store, &cut, &page).unwrap();
    store
        .lock()
        .unwrap()
        .execute_batch(
            "CREATE TEMP TABLE response_cut_ddl(value INTEGER); DROP TABLE response_cut_ddl",
        )
        .unwrap();
    response_at_cut(&store, &cut, &page).unwrap();
    store.lock().unwrap().execute_batch("PRAGMA ignore_check_constraints=ON; UPDATE entries SET observation_membership_witness=NULL WHERE id IN (SELECT entry_id FROM inherited_turns WHERE membership_digest IS NOT NULL); PRAGMA ignore_check_constraints=OFF").unwrap();
    assert!(response_at_cut(&store, &cut, &page).is_none());
}

#[test]
fn new_hidden_context_carriers_preserve_completed_responses() {
    let store = store();
    store.initialize(&[]).unwrap();
    for index in 0..8 {
        let name = format!("hidden-carrier-response-{index}");
        let attempt = response_start(&store, &name);
        response_message(&store, &attempt, &name);
        response_complete(&store, &attempt);
    }
    let before = store.observation_read_cut().unwrap();
    let page = response_page_at(&store, &before);
    let original = checked_response(&store, &before, &page);
    store.append_canonical(&request_context_message("new-hidden-context", "context")).unwrap();
    let after = store.observation_read_cut().unwrap();
    let selections = crate::response_completed::response_page_selections(&page);
    crate::sqlite::query_work::capture(&store.lock().unwrap());
    let repeated = store.observation_response_page(&after, &selections, true).unwrap();
    assert_eq!(response_folds(&store), 1);
    let fresh = store.observation_response_page(&after, &selections, true).unwrap();
    assert_eq!(format!("{fresh:?}"), format!("{repeated:?}"));
    let current = assert_response_page_oracle(&store, &after);
    assert_eq!(current.source_cut.as_ref(), Some(&after));
    let mut expected = original;
    assert_eq!(expected.source_cut.as_ref(), Some(&before));
    expected.source_cut.clone_from(&current.source_cut);
    assert_eq!(current, expected);
}

#[test]
fn completed_response_reads_each_owner_once_after_journal_advance() {
    let store = store();
    store.initialize(&[]).unwrap();
    for index in 0..8 {
        let name = format!("reuse-owner-{index}");
        let attempt = response_start(&store, &name);
        response_message(&store, &attempt, &name);
        response_complete(&store, &attempt);
    }
    let before = store.observation_read_cut().unwrap();
    let before_page = response_page_at(&store, &before);
    let original = checked_response(&store, &before, &before_page);
    let _running = response_start(&store, "reuse-active");
    let cut = store.observation_read_cut().unwrap();
    let mut page = response_page_at(&store, &cut);
    crate::sqlite::query_work::capture(&store.lock().unwrap());
    crate::response_completed::decorate_through(&store, &mut page, cut.read.journal).unwrap();
    assert_eq!(response_folds(&store), 1);
    assert_eq!(page.entries, original.entries);
    assert_response_page_oracle(&store, &cut);
    assert_eq!(assert_response_page_oracle(&store, &before), original);
    let accepted = store
        .accept_inbound(draft("new user after completed history"))
        .unwrap();
    store.adopt_pending_batch(accepted.sequence, None).unwrap();
    let after_adoption = store.observation_read_cut().unwrap();
    assert_ne!(
        after_adoption.read.mutation_revision,
        before.read.mutation_revision
    );
    let selections = crate::response_completed::response_page_selections(&before_page);
    crate::sqlite::query_work::capture(&store.lock().unwrap());
    store
        .observation_response_page(&after_adoption, &selections, true)
        .unwrap();
    assert_eq!(response_folds(&store), 1);
    let mut historical = response_page_at(&store, &before);
    crate::response_completed::decorate_through(&store, &mut historical, before.read.journal).unwrap();
    assert_eq!(historical, original);
    assert!(matches!(
        store.observation_checkpoint_head(&before, before.read.journal, 32, &|| false),
        Err(crate::StoreError::ObservationCutExpired)
    ));
    assert_response_page_oracle(&store, &after_adoption);
}

#[test]
fn response_reads_a_full_user_page_and_rechecks_changed_membership() {
    let store = store();
    let messages: Vec<_> = (0..40)
        .map(|index| user_message(&format!("cache-user-{index}"), "native user body"))
        .collect();
    store.initialize(&messages).unwrap();
    let cut = store.observation_read_cut().unwrap();
    let selections: Vec<_> = messages
        .iter()
        .enumerate()
        .map(|(index, _)| ResponsePageSelection {
            cursor: index as u64 + 1,
            kind: ResponsePageSelectionKind::Message(MessageId::new(format!("cache-user-{index}"))),
        })
        .collect();
    let first = store
        .observation_response_page(&cut, &selections[..32], true)
        .unwrap();
    assert!(
        first
            .items
            .iter()
            .all(|item| item.process.is_none() && item.response.is_none())
    );
    store
        .observation_response_page(&cut, &selections[..32], true)
        .unwrap();
    store
        .observation_response_page(&cut, &selections[32..], true)
        .unwrap();
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE entries SET transcript_kind=NULL WHERE message_ordinal=40",
            [],
        )
        .unwrap();
    let actual = store.observation_response_page(&cut, &selections[39..], true);
    let page = actual.unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(page.items[0].response.is_none());
    assert!(page.items[0].process.is_none());
    store.lock().unwrap().execute(
        "UPDATE entries SET transcript_kind='message',header_json=CAST(json_set(header_json,'$.role','tool') AS BLOB) WHERE message_ordinal=40",
        [],
    ).unwrap();
    assert!(store.observation_response_page(&cut, &selections[39..], true).is_err());
}

#[test]
fn response_read_discards_provisional_transaction_results() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "cache-write");
    response_message(&store, &attempt, "cache-write-message");
    response_complete(&store, &attempt);
    let cut = store.observation_read_cut().unwrap();
    let page = response_page_at(&store, &cut);
    let selections = crate::response_completed::response_page_selections(&page);
    {
        let mut connection = store.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        transaction
            .execute("UPDATE entries SET at=at+1 WHERE message_ordinal IS NOT NULL", [])
            .unwrap();
        let provisional = super::super::observation_response::read(
            &transaction,
            store.conversation_id(),
            &cut,
            &selections,
            true,
        )
        .unwrap();
        assert!(provisional.items.iter().any(|item| item.response.is_some()));
        transaction.rollback().unwrap();
    }
    let restored = assert_response_page_oracle(&store, &cut);
    assert!(restored.entries[0].completed_response.is_some());
}

#[test]
fn response_reads_terminal_only_delegated_proofs() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "cache-terminal-only");
    store
        .append_fixture_event(envelope(
            store.conversation_id(),
            "cache-terminal-only-end",
            Some(attempt.clone()),
            RuntimeEvent::AttemptCancelled {
                attempt_id: attempt,
                reason: CancellationReason::UserRequested,
            },
        ))
        .unwrap();
    let cut = store.observation_read_cut().unwrap();
    let original = assert_response_page_oracle(&store, &cut);
    assert!(
        original
            .entries
            .iter()
            .any(|entry| entry.turn_process.is_some())
    );
    assert_eq!(assert_response_page_oracle(&store, &cut), original);
}

fn selected_responses(
    store: &Session,
    cut: &ObservationReadCut,
) -> crate::observation::ResponsePage {
    let page = response_page_at(store, cut);
    let selections = crate::response_completed::response_page_selections(&page);
    let mut connection = store.lock().unwrap();
    let transaction = connection.transaction().unwrap();
    let validated = super::super::observation::ValidatedCut::new(
        &transaction,
        store.conversation_id(),
        cut,
    )
    .unwrap();
    super::super::observation_response::read_validated(
        &validated,
        &selections,
        true,
    )
    .unwrap()
}

#[test]
fn running_and_completed_facts_follow_the_selected_cut() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "response-owned");
    response_message(&store, &attempt, "response-owned-message");
    let running_cut = store.observation_read_cut().unwrap();
    let running = selected_responses(&store, &running_cut);
    assert_eq!(running.items.len(), 1);
    assert_response_page_oracle(&store, &running_cut);

    response_complete(&store, &attempt);
    let completed_cut = store.observation_read_cut().unwrap();
    let completed = selected_responses(&store, &completed_cut);
    assert!(completed.items[0].response.is_some());
    assert_response_page_oracle(&store, &completed_cut);

    response_start(&store, "response-owned-later");
    let historical = selected_responses(&store, &completed_cut);
    assert!(historical.items[0].response.is_some());
    assert_response_page_oracle(&store, &completed_cut);
}

#[test]
fn wide_user_identity_has_no_assistant_response() {
    let store = store();
    let message_id = "wide-native-user-".repeat(32);
    store.initialize(&[user_message(&message_id, "exact native body")]).unwrap();
    let cut = store.observation_read_cut().unwrap();
    let selection = ResponsePageSelection {
        cursor: 1,
        kind: ResponsePageSelectionKind::Message(MessageId::new(message_id)),
    };
    let page = store.observation_response_page(&cut, &[selection], true).unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(page.items[0].process.is_none());
    assert!(page.items[0].response.is_none());
    assert_response_page_oracle(&store, &cut);
}

#[test]
fn validated_user_page_shares_one_lookup_across_all_cursors() {
    use super::super::{observation::ValidatedCut, observation_response, query_work};

    let store = store();
    let messages: Vec<_> = (0..32)
        .map(|i| user_message(&format!("user-{i}"), "hello"))
        .collect();
    store.initialize(&messages).unwrap();
    let cut = store.observation_read_cut().unwrap();
    let selections = crate::response_completed::response_page_selections(&response_page_at(&store, &cut));
    assert_eq!(selections.len(), messages.len());

    let mut connection = store.lock().unwrap();
    let transaction = connection.transaction().unwrap();
    let validated = ValidatedCut::new(&transaction, store.conversation_id(), &cut).unwrap();
    query_work::capture(&transaction);
    let page = observation_response::read_validated(&validated, &selections, false).unwrap();
    let work = query_work::finish(&transaction);
    assert_eq!(page.items.len(), messages.len());
    assert!(page.items.iter().all(|item| item.process.is_none()
        && item.response.is_none()
        && !item.failure_deferred
        && item.models.is_none()
        && item.identity_fields.is_empty()));
    let calls = work.values().map(|w| w.calls).sum::<usize>();
    assert!(calls <= 2, "{work:?}");
    assert!(work.values().all(|w| w.scans == 0), "{work:?}");
}

#[test]
fn retry_source_seeks_the_request_and_prompt() {
    use super::super::{observation_response, query_work, test_support::append_completed_turns};

    let store = store();
    store.initialize(&[]).unwrap();
    append_completed_turns(&store, 1, 8, false);
    let connection = store.lock().unwrap();
    let (first, last): (u64, u64) = connection
        .query_row(
            "SELECT min(wire_sequence), max(wire_sequence) FROM request_documents",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let steps = |request| {
        query_work::capture(&connection);
        observation_response::retry_source(&connection, request, last).unwrap();
        let work = query_work::finish(&connection);
        work.values().map(|item| item.total_steps).sum::<i64>()
    };
    assert_eq!(steps(first), steps(last));
    assert!(observation_response::retry_source(&connection, last, first).is_err());
}

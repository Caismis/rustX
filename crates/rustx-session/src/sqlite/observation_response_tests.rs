use crate::observation::transcript::ViewTranscriptPage;
use crate::observation::{ObservationReadCut, ResponsePageSelection, ResponsePageSelectionKind};

fn response_folds(store: &Session) -> usize {
    crate::sqlite::query_work::finish(&store.lock().unwrap())
        .into_iter()
        .filter(|(sql, _)| sql.contains("FROM turn_prompts tp"))
        .map(|(_, work)| {
            assert_eq!((work.scans, work.sorts, work.automatic), (0, 0, 0));
            work.calls
        })
        .sum()
}

fn response_page_at(store: &Session, cut: &ObservationReadCut) -> ViewTranscriptPage {
    crate::observation::transcript::transcript_header_view(
        store.transcript_header_page(cut, None, 32).unwrap(),
    )
}
fn assert_response_page_oracle(
    store: &Session,
    cut: &ObservationReadCut,
) -> ViewTranscriptPage {
    let mut current = response_page_at(store, cut);
    let mut original = current.clone();
    crate::response_completed::native_oracle_decorate_through(
        store,
        &mut original,
        cut.read.journal,
    )
    .unwrap();
    crate::response_completed::decorate_through(store, &mut current, cut.read.journal).unwrap();
    assert_eq!(current, original);
    let head = store
        .observation_checkpoint_head(cut, cut.read.journal, 32, &|| false)
        .unwrap();
    assert_eq!(head.transcript, current);
    assert_eq!(
        head.occupancy,
        store.observation_occupancy(cut.read.journal).unwrap()
    );
    assert_eq!(
        head.trace_total,
        store.observation_trace_total(cut.read.journal).unwrap()
    );
    assert_eq!(
        head.projection_head,
        store.observation_projection_head(cut.read.journal).unwrap()
    );
    current
}

#[test]
fn bounded_response_page_reuses_one_owner_at_running_completed_and_old_cuts() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "shared");
    for index in 0..32 {
        response_message(&store, &attempt, &format!("shared-{index}"));
    }
    let running_cut = store.observation_read_cut().unwrap();
    let running = assert_response_page_oracle(&store, &running_cut);
    assert_eq!(running.entries.len(), 32);
    assert!(running.entries.iter().all(|entry| entry.response_pending));
    response_complete(&store, &attempt);
    assert_eq!(assert_response_page_oracle(&store, &running_cut), running);
    let cut = store.observation_read_cut().unwrap();
    let complete = assert_response_page_oracle(&store, &cut);
    assert_eq!(
        complete
            .entries
            .iter()
            .filter(|entry| entry.completed_response.is_some())
            .count(),
        1
    );
    let mut page = response_page_at(&store, &cut);
    crate::sqlite::query_work::capture(&store.lock().unwrap());
    crate::response_completed::decorate_through(&store, &mut page, cut.read.journal).unwrap();
    assert_eq!(
        response_folds(&store),
        1,
        "32 rows share one selected execution and member decode"
    );
}

#[test]
fn bounded_response_page_reads_every_distinct_owner() {
    let store = store();
    store.initialize(&[]).unwrap();
    for index in 0..32 {
        let name = format!("distinct-{index}");
        let attempt = response_start(&store, &name);
        response_message(&store, &attempt, &name);
        response_complete(&store, &attempt);
    }
    let cut = store.observation_read_cut().unwrap();
    let page = assert_response_page_oracle(&store, &cut);
    assert_eq!(
        page.entries
            .iter()
            .filter(|entry| entry.completed_response.is_some())
            .count(),
        32
    );
    let mut page = response_page_at(&store, &cut);
    crate::sqlite::query_work::capture(&store.lock().unwrap());
    crate::response_completed::decorate_through(&store, &mut page, cut.read.journal).unwrap();
    assert_eq!(response_folds(&store), 1);
}

#[test]
fn bounded_response_page_combines_ordinary_and_deferred_limit() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "mixed");
    for index in 0..32 {
        let id = if index % 2 == 0 {
            format!("mixed-{index}")
        } else {
            format!("mixed-{index}-{}", "水".repeat(400))
        };
        response_message(&store, &attempt, &id);
    }
    let running = store.observation_read_cut().unwrap();
    assert_response_page_oracle(&store, &running);
    response_complete(&store, &attempt);
    let cut = store.observation_read_cut().unwrap();
    let mut page = assert_response_page_oracle(&store, &cut);
    assert!(!page.entries.is_empty() && !page.deferred_entries.is_empty());
    assert_eq!(page.entries.len() + page.deferred_entries.len(), 32);
    let duplicate = page.deferred_entries[0].clone();
    page.deferred_entries.push(duplicate);
    assert!(matches!(
        crate::response_completed::decorate_through(&store, &mut page, cut.read.journal),
        Err(StoreError::InvalidReference(_))
    ));
    let selection = ResponsePageSelection {
        cursor: cut.read.transcript + 1,
        kind: ResponsePageSelectionKind::Process,
    };
    assert!(matches!(
        store.observation_response_page(&cut, &[selection], true),
        Err(StoreError::InvalidReference(_))
    ));
}

#[test]
fn bounded_response_page_keeps_terminal_only_and_failed_message_semantics() {
    use rustx_events::types::AttemptFailure;
    use rustx_transcript::runtime::types::RuntimeError;
    for failed in [false, true] {
        for has_message in [false, true] {
            let store = store();
            store.initialize(&[]).unwrap();
            let attempt = response_start(&store, "terminal");
            if has_message {
                response_message(&store, &attempt, "before-terminal");
            }
            let event = if failed {
                RuntimeEvent::AttemptFailed {
                    attempt_id: attempt.clone(),
                    error: AttemptFailure::Runtime {
                        error: RuntimeError::Internal {
                            message: "original failure 水".repeat(300),
                        },
                    },
                }
            } else {
                RuntimeEvent::AttemptCancelled {
                    attempt_id: attempt.clone(),
                    reason: CancellationReason::UserRequested,
                }
            };
            store
                .append_fixture_event(envelope(
                    store.conversation_id(),
                    "terminal-end",
                    Some(attempt),
                    event,
                ))
                .unwrap();
            let page = assert_response_page_oracle(&store, &store.observation_read_cut().unwrap());
            assert!(
                page.entries
                    .iter()
                    .all(|entry| entry.completed_response.is_none() && !entry.response_pending)
            );
            assert!(
                page.entries
                    .iter()
                    .any(|entry| entry.turn_process.is_some())
            );
        }
    }
}

#[test]
fn bounded_response_page_preserves_inherited_membership_and_corruption_refusal() {
    for id in ["inherited-response".to_owned(), "inherited水".repeat(300)] {
        let store = store();
        store
            .initialize_lineage(&member_completed_lineage(&id))
            .unwrap();
        let cut = store.observation_read_cut().unwrap();
        assert_response_page_oracle(&store, &cut);
        let page = response_page_at(&store, &cut);
        store.lock().unwrap().execute_batch("PRAGMA ignore_check_constraints=ON; UPDATE entries SET observation_membership_witness=NULL WHERE id IN (SELECT entry_id FROM inherited_turns WHERE membership_digest IS NOT NULL); PRAGMA ignore_check_constraints=OFF;").unwrap();
        let mut old = page.clone();
        let mut bulk = page;
        assert!(
            crate::response_completed::native_oracle_decorate_through(
                &store,
                &mut old,
                cut.read.journal
            )
            .is_err()
        );
        assert!(
            crate::response_completed::decorate_through(&store, &mut bulk, cut.read.journal)
                .is_err()
        );
    }
}

#[test]
fn bounded_response_page_reopens_and_preserves_old_cut_after_external_append() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("responses.sqlite");
    let conversation = ConversationId::generate();
    let writer = Session::open(conversation.clone(), &path).unwrap();
    writer.initialize(&[]).unwrap();
    let attempt = response_start(&writer, "reopen");
    response_message(&writer, &attempt, "reopen-message");
    response_complete(&writer, &attempt);
    let cut = writer.observation_read_cut().unwrap();
    let expected = assert_response_page_oracle(&writer, &cut);
    let reader = Session::open(conversation.clone(), &path).unwrap();
    let later = response_start(&writer, "later");
    response_message(&writer, &later, "later-message");
    response_complete(&writer, &later);
    assert_eq!(assert_response_page_oracle(&reader, &cut), expected);
    drop(reader);
    drop(writer);
    let reader = Session::open(conversation, &path).unwrap();
    assert_eq!(assert_response_page_oracle(&reader, &cut), expected);
    assert_response_page_oracle(&reader, &reader.observation_read_cut().unwrap());
}

#[test]
fn bounded_response_page_validates_selected_canonical_events() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "corrupt");
    response_message(&store, &attempt, "corrupt-message");
    response_complete(&store, &attempt);
    let cut = store.observation_read_cut().unwrap();
    let page = response_page_at(&store, &cut);
    store.lock().unwrap().execute(
        "UPDATE entries SET event_json=json_set(event_json,'$.sequence',999999) WHERE observation_assistant_ledger IS NOT NULL",
        [],
    ).unwrap();
    let mut old = page.clone();
    let mut bulk = page;
    assert!(
        crate::response_completed::native_oracle_decorate_through(
            &store,
            &mut old,
            cut.read.journal
        )
        .is_err()
    );
    assert!(
        crate::response_completed::decorate_through(&store, &mut bulk, cut.read.journal).is_err()
    );
}

#[test]
fn bounded_response_page_does_not_read_retry_for_running_response() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    for deferred in [false, true] {
        let store = store();
        store.initialize(&[]).unwrap();
        let attempt = response_start(&store, "lazy");
        let id = if deferred {
            "lazy水".repeat(300)
        } else {
            "lazy".to_owned()
        };
        response_message(&store, &attempt, &id);
        let cut = store.observation_read_cut().unwrap();
        store
            .lock()
            .unwrap()
            .authorizer(Some(|context: AuthContext<'_>| match context.action {
                AuthAction::Read {
                    table_name: "documents",
                    column_name: "content",
                } => Authorization::Deny,
                _ => Authorization::Allow,
            }))
            .unwrap();
        let page = assert_response_page_oracle(&store, &cut);
        assert!(
            page.entries
                .iter()
                .all(|entry| entry.completed_response.is_none())
        );
    }
}

include!("observation_response_work_tests.rs");

include!("observation_checkpoint_tests.rs");

include!("observation_response_cut_tests.rs");

use crate::sqlite::test_support::{response_complete, response_message, response_start};

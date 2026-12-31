use super::super::test_support::*;
use super::super::*;
use crate::CanonicalStore;
use crate::recovery::RecoveryEvidence;
use crate::sqlite::test_support::response_start;

fn history() -> SqliteConversationStore {
    let store = store();
    store.initialize(&[]).unwrap();
    super::super::append_completed_turns(&store, 0, 3, true);
    response_start(&store, "open");
    store
}

fn frontier(store: &SqliteConversationStore) -> serde_json::Value {
    let connection = store.lock().unwrap();
    let bytes: Vec<u8> = connection
        .query_row(
            "SELECT CAST(record->'$.recovery' AS BLOB) FROM conversations WHERE rowid=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn replace_frontier(store: &SqliteConversationStore, edit: impl FnOnce(&mut serde_json::Value)) {
    let mut value = frontier(store);
    edit(&mut value);
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE conversations SET record=json_set(record,'$.recovery',json(CAST(?1 AS TEXT))) WHERE rowid=1",
            [serde_json::to_vec(&value).unwrap()],
        )
        .unwrap();
}

fn next_event_sequence(store: &SqliteConversationStore) -> u64 {
    store
        .lock()
        .unwrap()
        .query_row(
            "SELECT (record->>'$.event_seq') FROM conversations WHERE rowid=1",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

fn rejected(store: &SqliteConversationStore, detail: &str) {
    let error = RecoveryEvidence::reconstruct(store)
        .unwrap_err()
        .to_string();
    assert!(error.contains(detail), "{error}");
}

#[test]
fn every_native_append_advances_the_frontier_exactly() {
    let store = history();
    let value = frontier(&store);
    assert_eq!(value["through"], next_event_sequence(&store));
    assert_eq!(value["attempts"].as_object().unwrap().len(), 1);
    assert!(value.get("repairs").is_none());
    RecoveryEvidence::reconstruct(&store).unwrap();
}

#[test]
fn the_frontier_commits_and_rolls_back_with_its_fact() {
    let store = history();
    let before = frontier(&store);
    assert!(
        before.get("primary").is_some_and(serde_json::Value::is_u64),
        "rollback equality must cover the primary-request pointer"
    );
    let sequence = next_event_sequence(&store);
    for commit in [false, true] {
        let mut connection = store.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        let attempt = AttemptId::new(format!("atomic-{commit}"));
        super::super::journal::persist_event_tx(
            &store.conn.event_guard,
            &transaction,
            store.conversation_id(),
            envelope(
                store.conversation_id(),
                "",
                Some(attempt.clone()),
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt,
                },
            ),
        )
        .unwrap();
        let inside: Vec<u8> = transaction
            .query_row(
                "SELECT CAST(record->'$.recovery' AS BLOB) FROM conversations WHERE rowid=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let inside: serde_json::Value = serde_json::from_slice(&inside).unwrap();
        assert_eq!(inside["through"], sequence + 1);
        if commit {
            transaction.commit().unwrap();
        } else {
            drop(transaction);
        }
        drop(connection);
        if commit {
            assert_eq!(frontier(&store)["through"], sequence + 1);
            assert_eq!(next_event_sequence(&store), sequence + 1);
        } else {
            assert_eq!(frontier(&store), before);
            assert_eq!(next_event_sequence(&store), sequence);
        }
    }
    RecoveryEvidence::reconstruct(&store).unwrap();
}

#[test]
fn a_frontier_ahead_of_the_journal_fails_closed() {
    let store = history();
    let ahead = next_event_sequence(&store) + 3;
    replace_frontier(&store, |value| value["through"] = ahead.into());
    rejected(&store, "frontier is ahead of the Journal");
}

#[test]
fn a_frontier_naming_another_row_fails_closed() {
    let store = history();
    replace_frontier(&store, |value| value["event"] = "other".into());
    rejected(&store, "anchor row identity");
    replace_frontier(&store, |value| {
        value["event"] = serde_json::Value::Null;
    });
    rejected(&store, "anchor identity");
}

#[test]
fn a_missing_anchor_row_fails_closed() {
    let store = history();
    let through = next_event_sequence(&store);
    {
        let connection = store.lock().unwrap();
        connection.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        connection
            .execute("DELETE FROM entries WHERE wire_sequence=?1", [through])
            .unwrap();
    }
    rejected(&store, "anchor row is missing");
}

#[test]
fn open_work_must_name_its_exact_journal_fact() {
    let store = history();
    replace_frontier(&store, |value| {
        let attempts = value["attempts"].as_object_mut().unwrap();
        let open = attempts.values_mut().next().unwrap();
        open["started"] = 1.into();
    });
    rejected(&store, "open attempt start");
}

#[test]
fn a_malformed_frontier_fails_closed() {
    let store = history();
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE conversations SET record=json_set(record,'$.recovery',CAST(?1 AS TEXT)) WHERE rowid=1",
            [b"{\"through\":".to_vec()],
        )
        .unwrap();
    rejected(&store, "recovery frontier is malformed");
}

#[test]
#[should_panic(expected = "disagrees with the full Journal fold")]
fn tampered_fold_state_is_caught_by_the_debug_oracle() {
    let store = history();
    replace_frontier(&store, |value| value["attempt_ordinal"] = 99.into());
    let _ = RecoveryEvidence::reconstruct(&store);
}

#[test]
#[should_panic(expected = "disagrees with the full Journal fold")]
fn a_journal_row_missing_behind_the_frontier_is_caught_by_the_debug_oracle() {
    let store = history();
    {
        let connection = store.lock().unwrap();
        connection.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        let terminal: u64 = connection
            .query_row(
                "SELECT min(wire_sequence) FROM entries WHERE event_kind='attempt_completed'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        connection
            .execute("DELETE FROM entries WHERE wire_sequence=?1", [terminal])
            .unwrap();
    }
    let _ = RecoveryEvidence::reconstruct(&store);
}

#[test]
fn root_page_and_journal_wal_work() {
    for tool in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("measure.sqlite");
        let store = SqliteConversationStore::open(ConversationId::generate(), &path).unwrap();
        store.initialize(&[]).unwrap();
        super::super::append_completed_turns(&store, 0, 3, tool);
        {
            let connection = store.lock().unwrap();
            connection
                .execute_batch("PRAGMA wal_autocheckpoint=0; PRAGMA wal_checkpoint(TRUNCATE)")
                .unwrap();
            let pages: Vec<(String, i64, i64)> = connection.prepare("SELECT pagetype, payload, unused FROM dbstat WHERE name='conversations' ORDER BY pageno").unwrap().query_map([], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap().map(Result::unwrap).collect();
            println!("tool={tool} idle root pages: {pages:?}");
            assert_eq!(pages.len(), 1, "idle root must not overflow");
            assert_eq!(pages[0].0, "leaf");
        }
        let wal_path = path.with_extension("sqlite-wal");
        let start = response_start(&store, "wal-probe");
        let after_append = std::fs::metadata(&wal_path).unwrap().len();
        crate::sqlite::test_support::response_complete(&store, &start);
        {
            let connection = store.lock().unwrap();
            connection
                .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
                .unwrap();
        }
        super::super::append_completed_turns(&store, 3, 1, tool);
        let turn = std::fs::metadata(&wal_path).unwrap().len();
        println!(
            "tool={tool} append frames={} turn frames={}",
            (after_append - 32) / 536,
            (turn - 32) / 536
        );
        assert_eq!((after_append - 32) % 536, 0);
        assert_eq!((turn - 32) % 536, 0);
        assert_eq!(frontier(&store)["through"], next_event_sequence(&store));
    }
}

#[test]
fn fleet_adoption_reopens_with_the_same_winner_and_requires_local_evidence() {
    use crate::InboxStore;
    use rustx_types::message::types::UserSource;

    for mixed in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fleet-frontier.sqlite");
        let conversation = ConversationId::generate();
        let store = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
        store.initialize(&[]).unwrap();
        let fleet = |key: &str| {
            let mut input = draft("Board post");
            input.source = UserSource::Fleet;
            input.correlation = Some(format!("fleet:team:run:{key}:member"));
            store.accept_fleet(input, None).unwrap().0
        };
        let first = fleet("first");
        let mut expected = first.message_id.clone();
        if mixed {
            store.accept_inbound(draft("older Human")).unwrap();
            expected = store
                .accept_inbound(draft("latest Human"))
                .unwrap()
                .message_id;
        }
        let last = fleet("last");
        store.adopt_pending_batch(last.sequence, None).unwrap();
        drop(store);
        let store = SqliteConversationStore::open(conversation, &path).unwrap();
        let report = crate::recovery::RecoveryPlan::classify(
            &RecoveryEvidence::reconstruct(&store).unwrap(),
        )
        .reconcile(&store, &rustx_types::runtime::types::SystemClock)
        .unwrap();
        assert_eq!(report.continuation_task_message(), Some(&expected));
        if !mixed {
            store.lock().unwrap().execute(
                "UPDATE submissions SET record=json_remove(record,'$.fleet_verified') WHERE correlation='fleet:team:run:first:member'",
                [],
            ).unwrap();
            rejected(&store, "adoption task provenance");
        }
    }
}

#[test]
fn reopened_store_keeps_settled_request_and_exact_adoption_task() {
    use crate::InboxStore;
    use rustx_types::message::types::UserSource;
    use rustx_types::runtime::identity::{AgentId, MessageId};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("permission-frontier.sqlite");
    let conversation = ConversationId::generate();
    let store = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    super::super::append_completed_turns(&store, 0, 1, false);
    let human = {
        let mut draft = draft("later human");
        draft.message_id = Some(MessageId::new("later-human"));
        store.accept_inbound(draft).unwrap()
    };
    store.adopt_pending_batch(human.sequence, None).unwrap();
    let notice = {
        let mut draft = draft("runtime notice");
        draft.message_id = Some(MessageId::new("later-notice"));
        draft.source = UserSource::Runtime;
        store.accept_inbound(draft).unwrap()
    };
    store.adopt_pending_batch(notice.sequence, None).unwrap();
    let delegated = {
        let mut draft = draft("later delegated");
        draft.message_id = Some(MessageId::new("later-delegated"));
        draft.source = UserSource::Agent {
            agent_id: AgentId::new("delegate"),
        };
        store.accept_inbound(draft).unwrap()
    };
    store.adopt_pending_batch(delegated.sequence, None).unwrap();
    let request_id: String = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT json_extract(event_json,'$.event.request_id') FROM entries WHERE event_kind='model_request_started' ORDER BY wire_sequence DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let request_sequence: u64 = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT max(wire_sequence) FROM entries WHERE event_kind='model_request_started'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    drop(store);

    let store = SqliteConversationStore::open(conversation, &path).unwrap();
    let report =
        crate::recovery::RecoveryPlan::classify(&RecoveryEvidence::reconstruct(&store).unwrap())
            .reconcile(&store, &rustx_types::runtime::types::SystemClock)
            .unwrap();
    assert_eq!(
        report
            .latest_primary_request()
            .map(rustx_types::runtime::identity::RequestId::as_str),
        Some(request_id.as_str())
    );
    assert_eq!(
        report
            .continuation_task_message()
            .map(rustx_types::runtime::identity::MessageId::as_str),
        Some("later-human")
    );
    replace_frontier(&store, |value| {
        value["task"]["at"] = request_sequence.into();
    });
    rejected(&store, "adoption task pointer");
}

#[test]
fn idle_history_requires_an_existing_quiet_and_authenticated_conversation() {
    use crate::InboxStore;
    let store = store();
    store.initialize(&[]).unwrap();
    assert!(!store.has_idle_history().unwrap());
    super::super::append_completed_turns(&store, 0, 1, true);
    assert!(store.has_idle_history().unwrap());
    let request = store.accept_inbound(draft("next")).unwrap();
    assert!(!store.has_idle_history().unwrap());
    store.adopt_pending_batch(request.sequence, None).unwrap();
    assert!(!store.has_idle_history().unwrap());
    let attempt = response_start(&store, "interrupt");
    assert!(!store.has_idle_history().unwrap());
    response_message(&store, &attempt, "answer");
    response_complete(&store, &attempt);
    assert!(store.has_idle_history().unwrap());
    replace_frontier(&store, |frontier| {
        frontier["event"] = serde_json::json!("wrong");
    });
    assert!(store.has_idle_history().is_err());
}

#[test]
fn idle_history_keeps_goal_controls_with_their_runtime() {
    use crate::InboxStore;
    use rustx_types::goal::GoalOrigin;
    use rustx_types::goal_lifecycle::GoalWrite;

    let store = store();
    store.initialize(&[user_message("prompt", "seed")]).unwrap();
    assert!(store.has_idle_history().unwrap());
    store
        .write_goal(GoalWrite::Create {
            objective: "Deliver".into(),
            budget: 3,
            origin: GoalOrigin::RuntimeControl,
        })
        .unwrap()
        .0
        .unwrap();
    assert!(!store.has_idle_history().unwrap());
}

#[test]
fn idle_history_requires_settled_seed_tool_calls_even_without_an_attempt() {
    let store = store();
    let (proposal, _) = derived_enrichment_proposal();
    store.initialize(&[proposal]).unwrap();
    assert_eq!(store.unsettled_canonical_tool_calls(None).unwrap().len(), 1);
    assert!(!store.has_idle_history().unwrap());
}

#[test]
fn idle_history_waits_for_independent_compaction_settlement() {
    use crate::JournalStore;
    use rustx_types::context::operation::{
        CompactionMode, CompactionOperationPhase, CompactionOperationStatus,
    };
    use rustx_types::runtime::identity::CompactionOperationId;
    let store = store();
    store.initialize(&[user_message("prompt", "seed")]).unwrap();
    assert!(store.has_idle_history().unwrap());
    let operation_id = CompactionOperationId::new("idle-proactive");
    let update = |phase| {
        envelope(
            store.conversation_id(),
            "",
            None,
            RuntimeEvent::CompactionOperationUpdated {
                status: CompactionOperationStatus {
                    operation_id: operation_id.clone(),
                    admission_generation: 1,
                    triggering_attempt_id: None,
                    waiting_attempt_id: None,
                    phase,
                    accepted_fragments: 0,
                    diagnostic: None,
                },
            },
        )
    };
    let started = envelope(
        store.conversation_id(),
        "",
        None,
        RuntimeEvent::CompactionStarted {
            operation_id: operation_id.clone(),
            mode: CompactionMode::Proactive,
        },
    );
    store
        .append_compaction_admission(started, update(CompactionOperationPhase::Generating))
        .unwrap();
    assert!(!store.has_idle_history().unwrap());
    store
        .append_event(update(CompactionOperationPhase::NoEffect))
        .unwrap();
    assert!(store.has_idle_history().unwrap());
}

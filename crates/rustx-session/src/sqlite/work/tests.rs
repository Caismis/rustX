use super::super::test_support::*;
use super::super::*;

use crate::sqlite::test_support::response_start;

#[test]
fn generation_slot_and_visible_entry_commit_together() {
    let store = store();
    store.initialize(&[]).unwrap();
    for commit in [false, true] {
        let mut db = store.lock().unwrap();
        let tx = db.transaction().unwrap();
        let attempt = AttemptId::for_conversation(store.conversation_id(), 42);
        super::super::journal::persist_event_tx(
            &store.conn,
            &crate::sqlite::WriteTx::detached(&tx),
            store.conversation_id(),
            envelope(
                store.conversation_id(),
                "",
                Some(attempt.clone()),
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ),
        )
        .unwrap();
        assert_eq!(
            super::leases(&tx, true)
                .unwrap()
                .task
                .unwrap()
                .attempt
                .unwrap(),
            attempt
        );
        if commit {
            tx.commit().unwrap();
        } else {
            tx.rollback().unwrap();
        }
        drop(db);
        let work = store.open_work().unwrap();
        assert_eq!(work.task.is_some(), commit);
        assert!(store.leases(false).unwrap().task.is_none());
        assert_eq!(store.dispatch_state(None).unwrap().task, work.task);
        assert_eq!(
            store.dispatch_state(None).unwrap().next_attempt,
            if commit { 43 } else { 0 }
        );
        assert_eq!(
            store.read_events(None, 2).unwrap().events.len(),
            usize::from(commit)
        );
    }
}

#[test]
fn disabled_or_spent_retries_leave_no_request_for_the_next_owner() {
    use rustx_transcript::runtime::types::SystemClock;

    let owner = rustx_identity::AgentId::new("root");
    for (limit, used) in [(None, 0), (Some(0), 0), (Some(3), 3)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation.sqlite");
        let id = ConversationId::generate();
        let store = Session::open(id.clone(), &path).unwrap();
        store.initialize(&[]).unwrap();
        let attempt = response_start(&store, "interrupted");
        let mut request = progress_request_snapshot(
            attempt.as_str(),
            "1",
            used,
            store.load_head().unwrap().revision,
            vec![],
        );
        request.max_retries = limit;
        request.transient_retries = used;
        crate::sqlite::bounded_work_tests::freeze_native_input(&store, &mut request);
        store
            .advance_turn(&attempt, 1, crate::TurnStep::Start)
            .unwrap();
        for retry in 0..used {
            let mut prior = request.clone();
            prior.identity.retry_number = retry;
            prior.transient_retries = retry;
            prior.request_id = prior.identity.request_id();
            prior.provisional_message_id = prior.identity.provisional_message_id();
            store
                .commit_model_turn_start(&[], &prior, chrono::Utc::now())
                .unwrap();
            store.fail_request_for_retry(&prior).unwrap();
        }
        store
            .commit_model_turn_start(&[], &request, chrono::Utc::now())
            .unwrap();
        drop(store);

        let store = Session::open(id, &path).unwrap();
        let dispatch = store.dispatch_state(None).unwrap();
        let task = dispatch.task.unwrap();
        assert_eq!(task.attempt.as_ref(), Some(&attempt));
        assert!(matches!(task.step, crate::work::Step::Request { .. }));
        assert!(
            task.claim(&store, &owner, &SystemClock, dispatch.next_attempt)
                .unwrap()
                .is_none()
        );
        let again = store.dispatch_state(None).unwrap();
        assert!(again.task.is_none());
        assert!(store.read_events(None,128).unwrap().events.iter().any(|step|
            matches!(&step.event,RuntimeEvent::AttemptFailed{attempt_id,..} if attempt_id==&attempt)));
    }
}

#[test]
fn root_page_and_journal_wal_work() {
    for tool in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("measure.sqlite");
        let store = Session::open(ConversationId::generate(), &path).unwrap();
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
        assert!(store.open_work().unwrap().task.is_none());
    }
}

fn input_owner(store: &Session) -> Option<rustx_identity::MessageId> {
    let checkpoint = store.dispatch_state(None).unwrap().task?;
    let ids = store.task_input(checkpoint.adoptions()).unwrap();
    let inputs = store.load_messages(&ids).unwrap();
    crate::work::batch_task(&inputs, false, |id| store.verified_fleet(id))
        .unwrap()
        .map(|message| message.id.clone())
}

#[test]
fn fleet_adoption_reopens_with_the_same_winner_and_requires_local_evidence() {
    use rustx_transcript::message::types::UserSource;

    for mixed in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fleet-work.sqlite");
        let conversation = ConversationId::generate();
        let store = Session::open(conversation.clone(), &path).unwrap();
        store.initialize(&[]).unwrap();
        let fleet = |key: &str| {
            let mut input = draft("Board post");
            input.source = UserSource::Fleet;
            input.correlation = Some(format!("fleet:team:run:{key}:member"));
            store.accept_fleet(input).unwrap()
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
        let store = Session::open(conversation, &path).unwrap();
        assert_eq!(input_owner(&store), Some(expected));
    }
}

#[test]
fn reopened_store_keeps_settled_request_and_exact_adoption_task() {
    use rustx_identity::{AgentId, MessageId};
    use rustx_transcript::message::types::UserSource;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("permission-work.sqlite");
    let conversation = ConversationId::generate();
    let store = Session::open(conversation.clone(), &path).unwrap();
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
    drop(store);

    let store = Session::open(conversation, &path).unwrap();
    let report = crate::recovery::attach(
        &store,
        &rustx_transcript::runtime::types::SystemClock,
        &[],
        false,
    )
    .unwrap();
    assert_eq!(
        report
            .latest_primary_request
            .as_ref()
            .map(rustx_identity::RequestId::as_str),
        Some(request_id.as_str())
    );
    assert_eq!(
        input_owner(&store)
            .as_ref()
            .map(rustx_identity::MessageId::as_str),
        Some("later-human")
    );
}

#[test]
fn idle_history_requires_a_quiet_conversation() {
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
}

#[test]
fn idle_history_keeps_goal_controls_with_their_runtime() {
    use rustx_events::goal_lifecycle::GoalWrite;
    use rustx_transcript::goal::GoalOrigin;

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
fn partial_results_without_an_attempt_block_idle_until_the_last_call() {
    use rustx_transcript::message::types::{
        AssistantContentBlock, ContentBlockIndex, ToolCallOccurrenceRef, ToolMessageBlock,
    };
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let id = ConversationId::generate();
    let store = Session::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    let (mut proposal, first) = derived_enrichment_proposal();
    let mut second = first.clone();
    second.id = rustx_identity::ToolCallId::new("second");
    let MessageBlock::Assistant(assistant) = &mut proposal else {
        unreachable!()
    };
    assistant
        .content
        .push(AssistantContentBlock::ToolCall(second.clone()));
    let result = |index, call: &rustx_transcript::tools::types::ToolCall| {
        MessageBlock::Tool(ToolMessageBlock {
            id: MessageId::new(format!("result-{index}")),
            occurrence: ToolCallOccurrenceRef::new(
                proposal.id().clone(),
                ContentBlockIndex::new(index),
            ),
            tool_call_id: call.id.clone(),
            tool_id: call.tool_id.clone(),
            result: success_result("done").into(),
        })
    };
    store.append_canonical(&proposal).unwrap();
    store.append_canonical(&result(1, &second)).unwrap();
    drop(store);
    let store = Session::open(id, &path).unwrap();
    assert!(!store.has_idle_history().unwrap());
    assert_eq!(store.unsettled_canonical_tool_calls(None).unwrap().len(), 1);
    let last = result(0, &first);
    store
        .append_canonical_with_event(
            &last,
            envelope(
                store.conversation_id(),
                "last-tool",
                None,
                RuntimeEvent::ToolMessageCommitted {
                    message_id: last.id().clone(),
                    tool_call_id: first.id.clone(),
                },
            ),
        )
        .unwrap();
    assert!(store.has_idle_history().unwrap());
}

#[test]
fn idle_history_waits_for_independent_compaction_settlement() {
    use rustx_events::context::operation::{
        CompactionMode, CompactionOperationPhase, CompactionOperationStatus,
    };
    use rustx_identity::CompactionOperationId;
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
        .append_fixture_event(update(CompactionOperationPhase::NoEffect))
        .unwrap();
    assert!(store.has_idle_history().unwrap());
}

#[test]
fn recovery_reads_the_active_attempt_without_folding_settled_events() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("open-work.sqlite");
    let conversation = ConversationId::generate();
    let store = Session::open(conversation.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    append_completed_turns(&store, 0, 3, false);
    let attempt = AttemptId::for_conversation(&conversation, 42);
    store
        .append_fixture_event(envelope(
            &conversation,
            "",
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt.clone(),
            },
        ))
        .unwrap();
    drop(store);

    let store = Session::open(conversation, &path).unwrap();
    // A LEFT JOIN references entries even when no task owns an event.
    // Measure executed reads so preparing the join cannot trip the check.
    query_work::capture(&store.lock().unwrap());
    let work = store.open_work().unwrap();
    let statements = query_work::finish(&store.lock().unwrap());
    assert_eq!(
        statements.values().map(|s| s.rows).sum::<usize>(),
        1,
        "{statements:?}"
    );
    assert!(statements.values().all(|s| s.scans == 0), "{statements:?}");
    assert_eq!(work.task.unwrap().attempt.unwrap(), attempt);
    assert_eq!(store.dispatch_state(None).unwrap().next_attempt, 43);
}

#[test]
fn missing_addressed_task_payload_is_never_skipped() {
    for kind in ["foreground_call", "active_job", "active_child"] {
        let store = store();
        store.initialize(&[]).unwrap();
        let record = if kind == "active_child" {
            r#"{"owner":42}"#
        } else {
            "[42,null]"
        };
        store
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO tasks(conversation_id,kind,task_key,status,record)
             VALUES(rustx_conversation_row(),?1,'test','running',?2)",
                [kind, record],
            )
            .unwrap();
        let error = if kind == "foreground_call" {
            store.call_tasks().err()
        } else {
            store.open_work().err()
        };
        assert!(
            error
                .unwrap()
                .to_string()
                .contains("missing task payload at 42")
        );
    }
}

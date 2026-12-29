use super::*;
use crate::process_death::{CONTROL_ENV, GATE_ENV};
use rustx_types::events::types::RuntimeEvent;
use rustx_types::goal::{GoalFact, GoalOrigin, GoalRef, GoalSnapshot};
use rustx_types::goal_lifecycle::GoalWrite;
use rustx_types::runtime::identity::MessageId;
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixListener;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn open(path: &Path) -> SqliteConversationStore {
    SqliteConversationStore::open(
        ConversationId::new("conv_129ce50d-d90b-7244-8587-63d3f10932a9"),
        path,
    )
    .unwrap()
}

fn create(store: &SqliteConversationStore) -> GoalSnapshot {
    store
        .write_goal(GoalWrite::Create {
            objective: "continue".into(),
            budget: 3,
            origin: GoalOrigin::RuntimeControl,
        })
        .unwrap()
        .0
        .unwrap()
}

fn round(reference: &GoalRef, id: &str) -> crate::InboundDraft {
    let mut input = draft("continue");
    input.source = UserSource::Runtime;
    input.kind = InboundKind::GoalContinuation(reference.clone());
    input.message_id = Some(MessageId::new(id));
    input
}

fn check_round(store: &SqliteConversationStore, before: &GoalSnapshot, id: &MessageId) {
    let mut expected = before.clone();
    expected.reference.revision += 1;
    expected.autonomous_rounds_consumed += 1;
    expected.last_round_message_id = Some(id.clone());
    assert_eq!(store.load_goal().unwrap().unwrap(), expected);
    let pending = store.load_pending().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(&pending[0].message_id, id);
    assert_eq!(
        pending[0].message.kind,
        InboundKind::GoalContinuation(before.reference.clone())
    );
    let events = store.read_events(None, 32).unwrap().events;
    let rounds: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.event {
            RuntimeEvent::Goal {
                fact: fact @ GoalFact::RoundAdmitted { .. },
            } => Some(fact),
            _ => None,
        })
        .collect();
    assert_eq!(rounds.len(), expected.autonomous_rounds_consumed as usize);
    assert_eq!(
        **rounds.last().unwrap(),
        GoalFact::RoundAdmitted {
            previous: before.reference.clone(),
            current: expected.reference,
            round: before.autonomous_rounds_consumed + 1,
            message_id: id.clone(),
        }
    );
}

#[test]
fn competing_goal_references_charge_only_the_winning_message() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("goal.db");
    let initial = create(&open(&path));
    for index in 0..2 {
        let left = open(&path);
        let right = open(&path);
        let before = left.load_goal().unwrap().unwrap();
        let gate = Barrier::new(2);
        let compete = |store: &SqliteConversationStore, reference: &GoalRef, id: &str| {
            let input = round(reference, id);
            gate.wait();
            store.accept_goal_round(reference, input).unwrap()
        };
        let left_id = if index == 0 { "first" } else { "stale" };
        let right_id = if index == 0 { "second" } else { "third" };
        let (a, b) = thread::scope(|scope| {
            let a = scope.spawn(|| compete(&left, &initial.reference, left_id));
            let b = compete(&right, &before.reference, right_id);
            (a.join().unwrap(), b)
        });
        assert_ne!(a.is_some(), b.is_some());
        if index == 1 {
            assert!(a.is_none());
        }
        let winner = MessageId::new(if a.is_some() { left_id } else { right_id });
        let accepted = a.or(b).unwrap();
        assert_eq!(accepted.message_id, winner);
        let receipt = accepted.goal_observation.unwrap();
        let current = receipt.view.current.as_ref().unwrap();
        assert_eq!(current.last_round_message_id.as_ref(), Some(&winner));
        assert_eq!(current.reference.id, before.reference.id);
        assert_eq!(current.reference.revision, before.reference.revision + 1);
        assert_eq!(current.autonomous_rounds_consumed, index + 1);
        let pending = receipt.pending.as_ref().unwrap();
        assert_eq!(pending.total, 1);
        assert_eq!(pending.read_cut, accepted.read_cut);
        assert_eq!(
            pending.selected.as_ref().unwrap().sequence,
            accepted.sequence.get()
        );
        let native = receipt.native.as_ref().unwrap();
        assert_eq!(native.read_cut.read, accepted.read_cut);
        let sequence = left
            .read_events(None, 32)
            .unwrap()
            .events
            .last()
            .unwrap()
            .sequence;
        assert_eq!(native.journal_range, Some((sequence, sequence)));
        drop((left, right));
        let store = open(&path);
        check_round(&store, &before, &accepted.message_id);
        let adopted = store.adopt_pending_batch(accepted.sequence, None).unwrap();
        assert_eq!(adopted.items[0].message_id, winner);
        assert!(
            store
                .accept_goal_round(&before.reference, round(&before.reference, "late"))
                .unwrap()
                .is_none()
        );
        assert_eq!(store.load_pending().unwrap(), []);
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(12))]
    #[test]
    fn generated_inbox_goal_history(order in [proptest::bool::ANY; 2], fault_slot in 0usize..4, edits in 1u64..4) {
        run_history(order, fault_slot, edits);
    }
}

fn run_history(order: [bool; 2], fault_slot: usize, edits: u64) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    let mut store = open(&path);
    let mut goal = create(&store);
    let mut committed = Vec::new();
    for (slot, is_goal) in order
        .into_iter()
        .flat_map(|first| [first, !first])
        .enumerate()
    {
        let id = format!("message-{slot}");
        let reference = goal.reference.clone();
        let admit = |store: &SqliteConversationStore| {
            if is_goal {
                store.accept_goal_round(&reference, round(&reference, &id))
            } else {
                let mut input = draft("original");
                input.message_id = Some(MessageId::new(&id));
                store.accept_inbound(input).map(Some)
            }
        };
        if slot == fault_slot {
            store.arm_fail_next_accept_commit();
            assert!(
                matches!(admit(&store), Err(ConversationStoreError::Storage(reason))
                    if reason == if is_goal { "fault injected: Goal accept commit" } else { "fault injected: accept commit" })
            );
            drop(store);
            store = open(&path);
            assert_eq!(store.load_goal().unwrap().as_ref(), Some(&goal));
            assert_eq!(store.load_pending().unwrap(), []);
            assert_eq!(store.load_canonical().unwrap(), committed);
            assert_eq!(
                store
                    .read_events(None, 32)
                    .unwrap()
                    .events
                    .iter()
                    .filter(|e| matches!(
                        e.event,
                        RuntimeEvent::Goal {
                            fact: GoalFact::RoundAdmitted { .. }
                        }
                    ))
                    .count(),
                goal.autonomous_rounds_consumed as usize
            );
        }
        let accepted = admit(&store).unwrap().unwrap();
        assert!(!accepted.retried);
        let message_id = MessageId::new(&id);
        assert_eq!(accepted.message_id, message_id);
        let mut input = draft("original");
        if is_goal {
            check_round(&store, &goal, &message_id);
            goal.reference.revision += 1;
            goal.autonomous_rounds_consumed += 1;
            goal.last_round_message_id = Some(message_id.clone());
            input = round(&reference, &id);
        } else {
            for revision in 0..edits {
                let current = expected(accepted.sequence, revision);
                let text = format!("edit-{slot}-{revision}");
                assert!(matches!(
                    store.edit_pending(&current, &text).unwrap(),
                    PendingMutationOutcome::Applied { .. }
                ));
                assert_eq!(
                    store.edit_pending(&current, "stale").unwrap(),
                    PendingMutationOutcome::Conflict
                );
                input = draft(&text);
            }
        }
        let pending = store.load_pending().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].message_id, message_id);
        let message = rustx_types::message::types::UserMessageBlock {
            id: message_id,
            content: input.content,
            source: input.source,
            kind: input.kind,
            timestamp: Some(input.timestamp),
        };
        assert_eq!(pending[0].message, message);
        assert_eq!(pending[0].revision, if is_goal { 0 } else { edits });
        let adopted = store.adopt_pending_batch(accepted.sequence, None).unwrap();
        assert_eq!(adopted.items.len(), 1);
        assert_eq!(adopted.items[0].message, message);
        assert!(adopted.items[0].transcript_cursor.is_some());
        committed.push(MessageBlock::User(message));
        drop(store);
        store = open(&path);
        assert_eq!(store.load_pending().unwrap(), []);
        assert_eq!(store.load_goal().unwrap().as_ref(), Some(&goal));
        assert_eq!(store.load_canonical().unwrap(), committed);
        if is_goal {
            assert!(admit(&store).unwrap().is_none());
        }
    }
}

fn kill_at(path: &Path, boundary: &str) {
    let socket = path.with_extension("sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", thread::current().name().unwrap()])
        .stdout(std::process::Stdio::null())
        .env("GOAL_CHILD_DB", path)
        .env(CONTROL_ENV, socket)
        .env(GATE_ENV, boundary)
        .spawn()
        .unwrap();
    let timeout = Duration::from_secs(15);
    let deadline = Instant::now() + timeout;
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(child.try_wait().unwrap().is_none());
                if Instant::now() >= deadline {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    panic!("missing gate {boundary}");
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("{e}"),
        }
    };
    stream.set_read_timeout(Some(timeout)).unwrap();
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line).unwrap(),
        serde_json::json!({"kind":"reached", "boundary":boundary})
    );
    child.kill().unwrap();
    assert_eq!(child.wait().unwrap().signal(), Some(9));
}

#[test]
fn goal_round_survives_process_death_at_both_commit_boundaries() {
    if let Some(path) = std::env::var_os("GOAL_CHILD_DB") {
        let store = open(Path::new(&path));
        let reference = store.load_goal().unwrap().unwrap().reference;
        store
            .accept_goal_round(&reference, round(&reference, "stable"))
            .unwrap()
            .unwrap();
        panic!("missed commit boundary");
    }
    for committed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("goal.db");
        let before = create(&open(&path));
        kill_at(
            &path,
            if committed {
                "after:accept_goal_round"
            } else {
                "before:accept_goal_round"
            },
        );
        let store = open(&path);
        let id = MessageId::new("stable");
        if committed {
            check_round(&store, &before, &id);
        } else {
            assert_eq!(store.load_goal().unwrap().unwrap(), before);
            assert_eq!(store.load_pending().unwrap(), []);
            assert_eq!(store.read_events(None, 32).unwrap().events.len(), 1);
        }
        let retry = store
            .accept_goal_round(&before.reference, round(&before.reference, "stable"))
            .unwrap();
        assert_eq!(retry.is_some(), !committed);
        drop(store);
        check_round(&open(&path), &before, &id);
    }
}

use super::child;
use super::harness::{Durable, FixedClock, Lab};
use rustx_events::types::RuntimeEvent;
use rustx_identity::AgentId;
use rustx_session::claim::{Action, Call, GenerationAction};
use rustx_session::work::Step;
use rustx_transcript::message::types::MessageBlock;

#[derive(Debug, PartialEq, Eq)]
enum Cut {
    Empty,
    Prepare,
    Recover,
    Wait,
    Unknown,
    After,
    Done,
}

fn claim(durable: &Durable) -> Cut {
    let store = durable.store();
    let report = durable.attach();
    let selected = store.dispatch_state(None).unwrap();
    assert_eq!(report.before.task, selected.task);
    let Some(task) = selected.task else {
        return if selected.next_attempt == 0 {
            Cut::Empty
        } else {
            Cut::Done
        };
    };
    let owner = task.attempt.clone().unwrap();
    assert_eq!(owner.conversation_ordinal(store.conversation_id()), Some(0));
    let phase = task.step.clone();
    let ready = task
        .claim(
            store,
            &AgentId::new("agent-fnd06"),
            &FixedClock,
            selected.next_attempt,
        )
        .unwrap()
        .expect("a claimed task");
    assert_eq!(ready.attempt, owner);
    let canonical = durable.canonical();
    match (phase, ready.action) {
        (Step::Prepare { .. }, Action::Prepare) => {
            assert_eq!(ready.input, [canonical[0].id().clone()]);
            assert_eq!(ready.closed_turn, 0);
            Cut::Prepare
        }
        (phase @ (Step::Request { .. } | Step::Retry { .. }), Action::Generation(next)) => {
            let snapshots = durable.request_snapshots();
            let latest = snapshots.last().unwrap();
            assert_eq!(next.snapshot.identity, latest.identity);
            assert_eq!(latest.identity.attempt_id, owner);
            let GenerationAction::Retry { wait, poll: None } = next.action else {
                panic!("expected a retry of the frozen request")
            };
            if let Step::Retry { wait: saved, .. } = phase {
                assert_eq!(wait, saved);
                Cut::Wait
            } else {
                assert_eq!(
                    store.dispatch_state(None).unwrap().task.unwrap().retry(),
                    Some(wait)
                );
                Cut::Recover
            }
        }
        (Step::Tools { assistant, .. }, Action::Tools(batch)) => {
            assert_eq!(batch.assistant.id, assistant);
            assert!(matches!(batch.calls.as_slice(), [Call::Interrupted]));
            Cut::Unknown
        }
        (
            Step::AfterTools {
                assistant, anchor, ..
            },
            Action::AfterTools {
                assistant: from,
                anchor: position,
                ..
            },
        ) => {
            assert_eq!(assistant, from);
            assert_eq!(anchor, position);
            assert_eq!(ready.closed_turn, 1);
            assert!(canonical.iter().any(|message| matches!(message, MessageBlock::Tool(tool) if tool.occurrence.assistant_message_id == from)));
            Cut::After
        }
        (other, _) => panic!("unexpected operation for {other:?}"),
    }
}

#[test]
fn lean_checkpoints_match_killed_host_transactions() {
    let cases = include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/crates/rustx-kernel/formal/checkpoint.inc"
    ));
    for (scenario, gate, nth, expected, counts) in cases {
        let lab = Lab::new();
        let effects = lab.workspace().join("effects");
        std::fs::write(&effects, "").unwrap();
        let mut process = lab.spawn_nth(scenario, Some(gate), nth);
        process.wait_reached(gate);
        process.sigkill();

        let db = lab.durable();
        let before = db.task();
        let ledger = db.journal();
        let count = |is: fn(&RuntimeEvent) -> bool| ledger.iter().filter(|e| is(&e.event)).count();
        let adoptions = count(|e| matches!(e, RuntimeEvent::InboundTurnAdopted { .. }));
        assert_eq!(
            adoptions,
            count(|e| matches!(e, RuntimeEvent::AttemptStarted { .. })),
            "{gate}"
        );
        let actual = [
            adoptions,
            count(|e| matches!(e, RuntimeEvent::ModelRequestStarted { .. })),
            count(|e| matches!(e, RuntimeEvent::ToolExecutionStarted { .. })),
            std::fs::read(&effects).unwrap().len(),
            count(|e| matches!(e, RuntimeEvent::ToolMessageCommitted { .. })),
            count(|e| matches!(e, RuntimeEvent::AttemptCompleted { .. })),
        ];
        assert_eq!(actual, counts, "{scenario} {gate} #{nth}");
        assert_eq!(db.request_snapshots().len(), counts[1]);
        assert_eq!(db.task(), before, "passive trace read at {gate}");
        assert_eq!(claim(&db), expected, "{scenario} {gate} #{nth}");
    }
}

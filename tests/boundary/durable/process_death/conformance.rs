//! The FND-06 process-death boundary matrix.
//!
//! Every test below is one row of `docs/process-death-conformance.md`:
//!
//! ```text
//! durable facts before kill -> allowed after reopen -> forbidden -> recovery action
//! ```
//!
//! The kill is always a real `SIGKILL` of a real child process that is
//! provably frozen — either inside an instrumented durable transition, or in a
//! control rendezvous where it is executing nothing. Nothing here sleeps to
//! reach a state, polls for one, or infers a race from log ordering.

use crate::durable::TranscriptItem;
use crate::events::types::RuntimeEvent;
use crate::message::types::{
    AgentStatusModuleId, AssistantContentBlock, InboundKind, MessageBlock, UserContentBlock,
};
use crate::runtime::recovery::{AttemptRecoveryClass, ResumeDisposition};
use crate::tools::types::ToolExecutionStatus;

use super::child;
use super::harness::{Durable, Lab};

fn has_p(durable: &Durable) -> bool {
    durable.has_event(|event| matches!(event, RuntimeEvent::ModelRequestCompleted { .. }))
}

fn has_c(durable: &Durable) -> bool {
    durable.has_event(|event| {
        matches!(
            event,
            RuntimeEvent::AssistantMessageCommitted { aborted: false, .. }
        )
    })
}

fn has_tool_start(durable: &Durable) -> bool {
    durable.has_event(|event| matches!(event, RuntimeEvent::ToolExecutionStarted { .. }))
}

fn assert_one_summary_with_retained_originals(durable: &Durable) {
    let projected = durable.store().projected_history().unwrap();
    assert_eq!(
        projected
            .messages
            .iter()
            .filter(|message| matches!(message, crate::model::ModelInputMessage::Derived(_)))
            .count(),
        1,
        "one independently durable Derived summary"
    );
    let retained: Vec<_> = projected
        .messages
        .iter()
        .filter_map(|message| message.canonical_id().cloned())
        .collect();
    let expected: Vec<_> = durable
        .canonical()
        .iter()
        .skip(1)
        .map(|message| message.id().clone())
        .collect();
    assert_eq!(
        retained, expected,
        "the recent canonical tail is retained exactly"
    );
    assert_eq!(projected.messages.len(), retained.len() + 1);
}

pub(super) const CUT_SHAPES: &[&str] = &[
    "user",
    "context",
    "context",
    "assistant-call",
    "tool",
    "assistant",
    "user",
    "assistant-call",
    "tool",
    "assistant",
    "user",
    "assistant",
];

fn shapes(messages: &[MessageBlock]) -> Vec<&'static str> {
    messages
        .iter()
        .map(|message| match message {
            MessageBlock::User(user) => match user.kind {
                InboundKind::Context(_) => "context",
                InboundKind::Message
                | InboundKind::Actionable
                | InboundKind::QueuedMessage
                | InboundKind::Inject
                | InboundKind::RequiredResult => "user",
                InboundKind::GoalContinuation(_) => "goal_continuation",
            },
            MessageBlock::Assistant(assistant) => {
                if assistant
                    .content
                    .iter()
                    .any(|block| matches!(block, AssistantContentBlock::ToolCall(_)))
                {
                    "assistant-call"
                } else {
                    "assistant"
                }
            }
            MessageBlock::Tool(_) => "tool",
        })
        .collect()
}

/// The durable `P < U < C` implication, re-read from the reopened authority.
///
/// The store enforces `C => U => P` on the way in; this re-proves it on the way
/// out, after a real `SIGKILL` at an arbitrary boundary.
fn assert_publication_implication(durable: &Durable) {
    let unsettled = durable.unsettled_publications();
    if has_c(durable) {
        assert!(has_p(durable), "a canonical Assistant exists without P");
        assert!(
            unsettled.is_empty(),
            "a canonical Assistant leaves no unsettled publication stream: {unsettled:?}"
        );
    }
    for record in &unsettled {
        if record.reached_publication_terminal() {
            assert!(has_p(durable), "a publication terminal exists without P");
        }
    }
}

fn canonical_text(messages: &[MessageBlock]) -> String {
    messages
        .iter()
        .map(|message| format!("{message:?}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn status_texts(messages: &[MessageBlock]) -> Vec<String> {
    messages
        .iter()
        .filter_map(|message| match message {
            MessageBlock::User(user)
                if matches!(
                    user.kind,
                    InboundKind::Context(crate::message::types::ContextKind::AgentStatus(_))
                ) =>
            {
                Some(
                    user.content
                        .iter()
                        .map(|block| match block {
                            UserContentBlock::Text(text) => text.text.clone(),
                            other => format!("{other:?}"),
                        })
                        .collect::<String>(),
                )
            }
            _ => None,
        })
        .collect()
}

fn todo_status_count(durable: &Durable) -> usize {
    durable
        .canonical()
        .iter()
        .filter(|message| {
            message
                .agent_status_metadata()
                .is_some_and(|metadata| metadata.contains(AgentStatusModuleId::Todo))
        })
        .count()
}

fn todo_emission_count(durable: &Durable) -> usize {
    durable.count_events(|event| {
        matches!(
            event,
            RuntimeEvent::ContextContributionEmitted { emission, .. }
                if emission.key == crate::context::status::TODO_STATUS_EMISSION_KEY
        )
    })
}

fn model_request_start_count(durable: &Durable) -> usize {
    durable.count_events(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. }))
}

fn tool_results(messages: &[MessageBlock]) -> Vec<(String, ToolExecutionStatus)> {
    messages
        .iter()
        .filter_map(|message| match message {
            MessageBlock::Tool(tool) => {
                Some((tool.tool_call_id.to_string(), tool.result.status.clone()))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn post_tool_batch_marker_is_not_recovered_after_external_side_effect_blocks_continuation() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::TOOL_TURN, Some("after:post_tool_batch_marker"));
    process.wait_reached("after:post_tool_batch_marker");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(
        durable
            .canonical()
            .iter()
            .filter(|message| matches!(message, MessageBlock::Tool(_)))
            .count(),
        1,
        "the complete canonical ToolResult batch committed before the marker"
    );
    assert_eq!(todo_status_count(&durable), 0);
    assert_eq!(todo_emission_count(&durable), 0);
    let starts_before = model_request_start_count(&durable);

    let mut resumed = lab.spawn(child::RESUME_IDLE, None);
    assert_eq!(
        resumed.wait_note_prefixed("recovery:"),
        "recovery:PendingInboundOnly"
    );
    resumed.wait_note("idle");
    resumed.sigkill();

    let durable = lab.durable();
    assert_eq!(
        model_request_start_count(&durable),
        starts_before,
        "the marker cannot create a replacement model turn after reopen"
    );
    assert_eq!(todo_status_count(&durable), 0);
    assert_eq!(todo_emission_count(&durable), 0);
}

#[test]
fn a_handed_over_script_recovers_the_same_committed_todo_exactly_once() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::TODO_STATUS_TURN,
        Some("after:post_tool_batch_marker"),
    );
    process.wait_reached("after:post_tool_batch_marker");
    process.sigkill();
    let durable = lab.durable();
    let before = durable.canonical();
    let effects = before
        .iter()
        .filter_map(|message| match message {
            MessageBlock::Tool(tool) => Some(&tool.result.todo_effects),
            _ => None,
        })
        .flatten()
        .collect::<Vec<_>>();
    assert_eq!(effects.len(), 1);
    let first = durable.recover().resume();
    assert_eq!(first, ResumeDisposition::PendingInboundOnly);
    assert_eq!(durable.recover().resume(), first);
    assert_eq!(durable.canonical(), before);
    assert_eq!(todo_emission_count(&durable), 0);
}

#[test]
fn committed_todo_suppression_survives_process_death() {
    let lab = Lab::new();
    let mut process = lab.spawn_nth(
        child::TODO_STATUS_TURN,
        Some("after:commit_model_turn_start"),
        10,
    );
    process.wait_reached("after:commit_model_turn_start");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(model_request_start_count(&durable), 10);
    assert_eq!(todo_status_count(&durable), 1);
    assert_eq!(todo_emission_count(&durable), 1);
    let saved = durable.request_snapshots().pop().unwrap();
    let request = durable
        .store()
        .reconstruct_model_request(&saved.request_id)
        .unwrap();
    let head_before = durable
        .store()
        .latest_contribution_emission(
            &crate::runtime::identity::ContextContributorIdentity::Native(
                crate::runtime::identity::NativeContextContributor::AgentStatus,
            ),
            crate::context::TODO_STATUS_EMISSION_KEY,
        )
        .expect("Todo suppression head lookup")
        .expect("the committed Todo emission has a head");
    assert_eq!(
        head_before.canonical_message_id,
        durable
            .canonical()
            .iter()
            .find_map(|message| {
                message.agent_status_metadata().and_then(|metadata| {
                    metadata
                        .contains(AgentStatusModuleId::Todo)
                        .then(|| crate::conversation::message_id_of(message))
                })
            })
            .expect("the Todo status message")
    );

    let mut resumed = lab.spawn(child::COLD_RESUME, None);
    resumed.resume_until("settled");
    resumed.sigkill();

    let durable = lab.durable();
    assert_eq!(model_request_start_count(&durable), 11);
    assert_eq!(todo_status_count(&durable), 1);
    assert_eq!(todo_emission_count(&durable), 1);
    assert_eq!(
        durable
            .store()
            .load_request_snapshot(&saved.request_id)
            .unwrap(),
        saved
    );
    assert_eq!(
        durable
            .store()
            .reconstruct_model_request(&saved.request_id)
            .unwrap(),
        request
    );
    let head_after = durable
        .store()
        .latest_contribution_emission(
            &crate::runtime::identity::ContextContributorIdentity::Native(
                crate::runtime::identity::NativeContextContributor::AgentStatus,
            ),
            crate::context::TODO_STATUS_EMISSION_KEY,
        )
        .expect("Todo suppression head lookup")
        .expect("the Todo suppression head");
    assert_eq!(
        head_after.fingerprint, head_before.fingerprint,
        "the identical semantic reminder remains suppressed after reopen"
    );
    assert_eq!(
        head_after.logical_step_origin, head_before.logical_step_origin,
        "restart does not reset or advance Todo cooldown progress"
    );
}

#[test]
fn uncommitted_todo_emission_does_not_survive_process_death() {
    let lab = Lab::new();
    let mut process = lab.spawn_nth(
        child::TODO_STATUS_TURN,
        Some("before:commit_model_turn_start"),
        10,
    );
    process.wait_reached("before:commit_model_turn_start");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(model_request_start_count(&durable), 9);
    assert_eq!(todo_status_count(&durable), 0);
    assert_eq!(todo_emission_count(&durable), 0);
    assert!(
        durable
            .store()
            .latest_contribution_emission(
                &crate::runtime::identity::ContextContributorIdentity::Native(
                    crate::runtime::identity::NativeContextContributor::AgentStatus
                ),
                crate::context::TODO_STATUS_EMISSION_KEY,
            )
            .expect("Todo suppression head lookup")
            .is_none(),
        "the failed start has no durable suppression head"
    );

    let mut recovered = lab.spawn(child::RESUME_IDLE, None);
    recovered.wait_note("idle");
    recovered.sigkill();

    let durable = lab.durable();
    assert_eq!(model_request_start_count(&durable), 9);
    assert_eq!(todo_emission_count(&durable), 0);

    let mut resumed = lab.spawn(child::COLD_RESUME, None);
    resumed.resume_until("settled");
    resumed.sigkill();

    let durable = lab.durable();
    assert_eq!(model_request_start_count(&durable), 10);
    assert_eq!(todo_status_count(&durable), 1);
    assert_eq!(todo_emission_count(&durable), 1);
    assert!(
        durable
            .store()
            .latest_contribution_emission(
                &crate::runtime::identity::ContextContributorIdentity::Native(
                    crate::runtime::identity::NativeContextContributor::AgentStatus
                ),
                crate::context::TODO_STATUS_EMISSION_KEY,
            )
            .expect("Todo suppression head lookup")
            .is_some(),
        "the next admitted request commits the outstanding reminder"
    );
}

fn system_prompt(durable: &Durable, index: usize) -> String {
    durable
        .request_snapshots()
        .get(index)
        .unwrap_or_else(|| panic!("request snapshot {index} exists"))
        .effective_system_prompt
        .clone()
}

fn tool_names(durable: &Durable, index: usize) -> Vec<String> {
    durable
        .request_snapshots()
        .get(index)
        .unwrap_or_else(|| panic!("request snapshot {index} exists"))
        .tool_definitions
        .iter()
        .map(|tool| tool.name.clone())
        .collect()
}

#[test]
fn inbound_acceptance_is_atomic() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::TEXT_TURN, Some("before:accept_inbound"));
    process.wait_reached("before:accept_inbound");
    process.sigkill();

    let durable = lab.durable();
    assert!(durable.canonical().is_empty(), "nothing became canonical");
    assert!(
        durable.store().load_pending().expect("pending").is_empty(),
        "nothing became pending"
    );
    let report = durable.recover();
    assert_eq!(report.attempt_class(), &AttemptRecoveryClass::NotStarted);
    assert_eq!(report.pending_inbound(), 0);
    assert_eq!(report.resume(), ResumeDisposition::PendingInboundOnly);
}

#[test]
fn goal84_process_death_cannot_split_round_accounting_from_ordinary_pending_work() {
    for (gate, consumed) in [
        ("before:accept_goal_round", 0),
        ("after:accept_goal_round", 1),
    ] {
        let lab = Lab::new();
        let mut process = lab.spawn(child::GOAL_ROUND, Some(gate));
        process.wait_reached(gate);
        process.sigkill();
        for _ in 0..2 {
            let durable = lab.durable();
            let goal = durable.store().load_goal().unwrap().unwrap();
            assert_eq!(goal.autonomous_rounds_consumed, consumed);
            assert_eq!(goal.reference.revision, u64::from(consumed) + 1);
            assert_eq!(goal.phase, crate::goal::GoalPhase::Active);
            let facts = durable.store().read_events(None, 256).unwrap().events;
            let rounds: Vec<_> = facts
                .iter()
                .filter_map(|event| match &event.event {
                    crate::events::types::RuntimeEvent::Goal {
                        fact:
                            crate::goal::GoalFact::RoundAdmitted {
                                message_id, round, ..
                            },
                    } => Some((message_id, round)),
                    _ => None,
                })
                .collect();
            assert_eq!(rounds.len(), consumed as usize);
            if let Some((message_id, round)) = rounds.first() {
                assert_eq!(Some(*message_id), goal.last_round_message_id.as_ref());
                assert_eq!(**round, consumed);
            }
            let pending = durable.store().load_pending().unwrap();
            assert_eq!(pending.len(), consumed as usize);
            assert_eq!(durable.recover().pending_inbound(), consumed as usize);
            if let Some(pending) = pending.first() {
                assert_eq!(
                    goal.last_round_message_id.as_ref(),
                    Some(&pending.message_id)
                );
            }
        }
    }
}

#[test]
fn accepted_inbound_survives_as_pending_only() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::INBOUND_ONLY, Some("after:accept_inbound"));
    process.wait_reached("after:accept_inbound");
    assert_eq!(&std::fs::read(lab.database()).unwrap()[18..20], &[2, 2]);
    assert!(
        lab.database()
            .with_file_name("store.sqlite-wal")
            .metadata()
            .unwrap()
            .len()
            > 32,
        "the killed writer must have real WAL frames"
    );
    process.sigkill();

    let mut original = None;
    for _ in 0..2 {
        let durable = lab.durable();
        let receipt = durable
            .store()
            .lookup_inbound(child::INBOUND_CORRELATION)
            .unwrap()
            .unwrap();
        assert_eq!(&receipt, original.get_or_insert_with(|| receipt.clone()));
        let pending = durable.store().load_pending().expect("pending");
        let [item] = pending.as_slice() else {
            panic!("one pending input")
        };
        assert_eq!(item.message_id, receipt.message_id);
        assert_eq!(item.sequence, receipt.inbound_sequence);
        assert!(durable.canonical().is_empty(), "nothing became canonical");
        let report = durable.recover();
        assert_eq!(report.attempt_class(), &AttemptRecoveryClass::NotStarted);
        assert_eq!(report.pending_inbound(), 1);
        assert_eq!(report.resume(), ResumeDisposition::PendingInboundOnly);
    }
}

#[test]
fn accepted_inbound_is_never_adopted_by_a_dead_process() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::INBOUND_ONLY, None);
    process.wait_note_prefixed("accepted:");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(durable.store().load_pending().expect("pending").len(), 1);
    assert_eq!(
        durable.canonical(),
        [] as [crate::message::types::MessageBlock; 0]
    );
    assert_eq!(durable.recover().pending_inbound(), 1);
}

#[test]
fn idle_acceptance_and_adoption_roll_back_together() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::TEXT_TURN, Some("before:adopt_pending_batch"));
    process.wait_reached("before:adopt_pending_batch");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(durable.store().load_pending().expect("pending").len(), 0);
    assert_eq!(
        durable.canonical(),
        [] as [crate::message::types::MessageBlock; 0]
    );
    assert_eq!(durable.recover().pending_inbound(), 0);
}

#[test]
fn adopted_inbound_is_canonical_and_no_longer_pending() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::TEXT_TURN, Some("after:adopt_pending_batch"));
    process.wait_reached("after:adopt_pending_batch");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(
        durable.store().load_pending().expect("pending"),
        [] as [crate::durable::inbox::PendingInboundItem; 0]
    );
    assert_eq!(shapes(&durable.canonical()), vec!["user"]);
    let report = durable.recover();
    assert_eq!(report.pending_inbound(), 0);
    assert!(matches!(
        report.attempt_class(),
        AttemptRecoveryClass::AdmittedWithoutExternalStart { .. }
    ));
    assert_eq!(
        report.resume(),
        ResumeDisposition::ContinueAdoptedTurn { goal: None }
    );
}

#[test]
fn first_turn_admission_is_all_or_nothing_across_process_death() {
    for (boundary, committed) in [
        ("during:commit_attempt_first_turn", false),
        ("after:event:attempt_started", true),
    ] {
        let lab = Lab::new();
        let mut process = lab.spawn(child::TEXT_TURN, Some(boundary));
        process.wait_reached(boundary);
        process.sigkill();
        let durable = lab.durable();
        assert_eq!(
            shapes(&durable.canonical()),
            if committed { vec!["user"] } else { vec![] }
        );
        assert_eq!(
            durable.store().load_pending().unwrap(),
            [] as [crate::durable::inbox::PendingInboundItem; 0]
        );
        assert_eq!(
            durable.count_events(|event| matches!(event, RuntimeEvent::AttemptStarted { .. })),
            usize::from(committed)
        );
        assert_eq!(
            durable.count_events(|event| matches!(event, RuntimeEvent::TurnStarted)),
            usize::from(committed)
        );
        assert!(!durable.has_event(|event| matches!(
            event,
            RuntimeEvent::ModelRequestStarted { .. } | RuntimeEvent::ToolExecutionStarted { .. }
        )));
        let report = durable.recover();
        if committed {
            assert!(matches!(
                report.attempt_class(),
                AttemptRecoveryClass::AdmittedWithoutExternalStart { .. }
            ));
        } else {
            assert_eq!(report.attempt_class(), &AttemptRecoveryClass::NotStarted);
        }
        assert_eq!(
            report.resume(),
            if committed {
                ResumeDisposition::ContinueAdoptedTurn { goal: None }
            } else {
                ResumeDisposition::PendingInboundOnly
            }
        );
        let repeated = durable.recover();
        assert_eq!(
            repeated.resume(),
            if committed {
                ResumeDisposition::ContinueAdoptedTurn { goal: None }
            } else {
                ResumeDisposition::PendingInboundOnly
            }
        );
        assert!(repeated.reconciliation().is_empty());
        assert_eq!(
            durable.count_events(|event| matches!(event, RuntimeEvent::InboundTurnAdopted { .. })),
            usize::from(committed)
        );
        assert_eq!(
            shapes(&durable.canonical()),
            if committed { vec!["user"] } else { vec![] }
        );
    }
}

#[test]
fn a_turn_adopted_after_a_settled_attempt_continues() {
    let lab = Lab::new();
    let mut process = lab.spawn_nth(child::SECOND_TURN, Some("after:adopt_pending_batch"), 2);
    process.wait_note("first-attempt-settled");
    process.resume();
    process.wait_reached("after:adopt_pending_batch");
    process.sigkill();

    let durable = lab.durable();
    assert!(
        durable.store().load_pending().expect("pending").is_empty(),
        "the second message is adopted, not pending"
    );
    assert_eq!(
        shapes(&durable.canonical()),
        vec!["user", "context", "context", "assistant", "user"],
        "the first turn is answered and the second turn is canonical"
    );
    let report = durable.recover();
    assert!(matches!(
        report.attempt_class(),
        AttemptRecoveryClass::AdmittedWithoutExternalStart { .. }
    ));
    assert_eq!(
        report.resume(),
        ResumeDisposition::ContinueAdoptedTurn { goal: None },
        "the turn adopted after the settled attempt is still owed an answer"
    );
}

#[test]
fn a_turn_drained_into_a_live_attempt_continues() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::STREAMING_INBOUND, Some("after:settle_model_turn"));
    process.wait_note("second-inbound-accepted");
    process.resume();
    process.wait_reached("after:settle_model_turn");
    process.sigkill();

    let durable = lab.durable();
    assert!(
        durable.store().load_pending().expect("pending").is_empty(),
        "the drained message left the Pending Inbound Inbox"
    );
    assert_eq!(
        shapes(&durable.canonical()),
        vec!["user", "context", "context", "assistant", "user"],
        "the drained message is canonical behind the answered first turn"
    );
    assert!(
        has_p(&durable),
        "the previous request's provider outcome is durably known"
    );
    let report = durable.recover();
    assert!(
        matches!(
            report.attempt_class(),
            AttemptRecoveryClass::ExternalOutcomeKnown { .. }
        ),
        "the interrupted attempt carries a known external outcome, not a fresh one: {:?}",
        report.attempt_class()
    );
    assert_eq!(
        report.resume(),
        ResumeDisposition::ContinueAdoptedTurn { goal: None },
        "the turn drained into the dead attempt is still owed an answer"
    );
}

#[test]
fn an_adopted_turn_survives_the_recovery_terminal_of_a_second_death() {
    let lab = Lab::new();
    let mut process = lab.spawn_nth(child::SECOND_TURN, Some("after:event:attempt_started"), 2);
    process.wait_note("first-attempt-settled");
    process.resume();
    process.wait_reached("after:event:attempt_started");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(
        shapes(&durable.canonical()),
        vec!["user", "context", "context", "assistant", "user"]
    );

    let first = durable.recover();
    assert!(
        matches!(
            first.attempt_class(),
            AttemptRecoveryClass::AdmittedWithoutExternalStart { .. }
        ),
        "the second turn's attempt started nothing: {:?}",
        first.attempt_class()
    );
    assert_eq!(
        first.resume(),
        ResumeDisposition::ContinueAdoptedTurn { goal: None }
    );
    assert!(first.reconciliation().attempt_terminal.is_some());

    let repeated = durable.recover();
    assert_eq!(
        repeated.attempt_class(),
        &AttemptRecoveryClass::AlreadyTerminal
    );
    assert_eq!(
        repeated.resume(),
        ResumeDisposition::ContinueAdoptedTurn { goal: None },
        "the recovery terminal transferred the obligation instead of consuming it"
    );
    assert!(repeated.reconciliation().is_empty());

    let mut resumed = lab.spawn(child::RESUME_IDLE, Some("after:event:attempt_started"));
    resumed.wait_reached("after:event:attempt_started");
    resumed.sigkill();

    let durable = lab.durable();
    let second = durable.recover();
    assert!(
        matches!(
            second.attempt_class(),
            AttemptRecoveryClass::AdmittedWithoutExternalStart { .. }
        ),
        "the continuation attempt started nothing either: {:?}",
        second.attempt_class()
    );
    assert_eq!(
        second.resume(),
        ResumeDisposition::ContinueAdoptedTurn { goal: None },
        "the turn is still owed an answer after a chain of deaths"
    );

    assert_eq!(
        shapes(&durable.canonical()),
        vec!["user", "context", "context", "assistant", "user"],
        "the adopted turn is canonical exactly once"
    );
    assert_eq!(
        durable.store().load_pending().expect("pending"),
        [] as [crate::durable::inbox::PendingInboundItem; 0]
    );
    assert_eq!(
        durable.count_events(|event| matches!(event, RuntimeEvent::InboundTurnAdopted { .. })),
        2,
        "one adoption per turn, however many restarts"
    );
    assert_eq!(
        durable.count_events(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. })),
        1,
        "only the first turn was ever carried to the provider"
    );
}

#[test]
fn an_answered_turn_is_not_continued_after_reopen() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::SECOND_TURN, None);
    process.wait_note("first-attempt-settled");
    process.sigkill();

    let durable = lab.durable();
    let report = durable.recover();
    assert_eq!(
        report.attempt_class(),
        &AttemptRecoveryClass::AlreadyTerminal
    );
    assert_eq!(
        report.resume(),
        ResumeDisposition::PendingInboundOnly,
        "a settled conversation owes nothing and starts nothing"
    );
}

#[test]
fn assistant_canonical_commit_is_atomic() {
    let before = Lab::new();
    let mut process = before.spawn(child::TEXT_TURN, Some("before:settle_model_turn"));
    process.wait_reached("before:settle_model_turn");
    process.sigkill();
    let durable = before.durable();
    assert_eq!(
        shapes(&durable.canonical()),
        vec!["user", "context", "context"]
    );
    assert!(!has_c(&durable));
    assert_publication_implication(&durable);

    let after = Lab::new();
    let mut process = after.spawn(child::TEXT_TURN, Some("after:settle_model_turn"));
    process.wait_reached("after:settle_model_turn");
    process.sigkill();
    let durable = after.durable();
    assert_eq!(
        shapes(&durable.canonical()),
        vec!["user", "context", "context", "assistant"]
    );
    assert_eq!(
        durable
            .count_events(|event| matches!(event, RuntimeEvent::AssistantMessageCommitted { .. })),
        1,
        "exactly one canonical Assistant acceptance"
    );
    assert_publication_implication(&durable);
}

#[test]
fn tool_result_batch_commit_is_atomic() {
    let before = Lab::new();
    let mut process = before.spawn(child::TOOL_TURN, Some("before:append_canonical_batch"));
    process.wait_reached("before:append_canonical_batch");
    process.sigkill();
    let durable = before.durable();
    assert_eq!(
        shapes(&durable.canonical()),
        vec!["user", "context", "context", "assistant-call"]
    );
    assert_eq!(
        tool_results(&durable.canonical()),
        [] as [(
            std::string::String,
            crate::tools::types::ToolExecutionStatus
        ); 0]
    );

    let after = Lab::new();
    let mut process = after.spawn(child::TOOL_TURN, Some("after:append_canonical_batch"));
    process.wait_reached("after:append_canonical_batch");
    process.sigkill();
    let durable = after.durable();
    assert_eq!(
        shapes(&durable.canonical()),
        vec!["user", "context", "context", "assistant-call", "tool"]
    );
    assert!(
        durable
            .recover()
            .reconciliation()
            .repaired_tool_results
            .is_empty(),
        "a committed batch needs no repair"
    );
}

#[test]
fn background_terminal_publication_is_atomic() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::BACKGROUND_TOOL,
        Some("after:event:background_execution_committed"),
    );
    process.wait_reached("after:event:background_execution_committed");
    process.sigkill();

    let durable = lab.durable();
    assert!(
        !durable
            .has_event(|event| matches!(event, RuntimeEvent::BackgroundTerminalPublished { .. })),
        "no half-published lineage terminal exists"
    );
    let report = durable.recover();
    assert_eq!(report.background_classes().len(), 1);
    assert_eq!(report.reconciliation().background_terminals.len(), 1);
    assert_eq!(
        durable.count_events(|event| matches!(
            event,
            RuntimeEvent::BackgroundTerminalPublished { .. }
        )),
        1
    );
}

#[test]
fn kill_before_settlement_loses_only_the_held_prefix() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::TEXT_TURN, Some("during:model_settlement_provider"));
    process.wait_reached("during:model_settlement_provider");
    process.sigkill();

    let durable = lab.durable();
    assert!(!has_p(&durable), "P never committed");
    assert!(!has_c(&durable), "C never committed");
    assert_eq!(durable.unsettled_publications().len(), 0);
    assert_publication_implication(&durable);

    let report = durable.recover();
    assert_eq!(report.publication_classes().len(), 0);
    assert_eq!(report.resume(), ResumeDisposition::BlockedIndeterminate);
    assert!(!has_c(&durable), "recovery never fabricates the Assistant");
}

#[test]
fn structural_finish_failure_is_incomplete_without_p() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::STRUCTURAL_FAILURE, Some("before:abort_publication"));
    process.wait_reached("before:abort_publication");
    process.sigkill();

    let durable = lab.durable();
    assert!(!has_p(&durable), "the structural rejection precedes P");
    assert_eq!(durable.unsettled_publications().len(), 0);
    assert_publication_implication(&durable);

    let report = durable.recover();
    assert_eq!(report.publication_classes().len(), 0);
    assert_eq!(report.resume(), ResumeDisposition::BlockedIndeterminate);
    assert!(
        !has_tool_start(&durable),
        "an incomplete proposal never became an execution"
    );
}

#[test]
fn p_committed_and_u_missing_is_incomplete() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::REJECTED_TOOL_TURN,
        Some("after:event:model_request_completed"),
    );
    process.wait_reached("after:event:model_request_completed");
    process.sigkill();

    let durable = lab.durable();
    assert!(has_p(&durable));
    assert!(!has_c(&durable));
    let streams = durable.unsettled_publications();
    assert_eq!(streams.len(), 1);
    assert!(!streams[0].reached_publication_terminal());
    assert_publication_implication(&durable);

    let report = durable.recover();
    assert_eq!(report.reconciliation().discarded_publications.len(), 1);
    assert_eq!(durable.unsettled_publications(), []);
    assert!(
        matches!(
            report.attempt_class(),
            AttemptRecoveryClass::ExternalOutcomeKnown { .. }
        ),
        "a durable provider outcome is known, never indeterminate: {:?}",
        report.attempt_class()
    );
}

#[test]
fn u_committed_and_c_missing_is_unaccepted() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::REJECTED_TOOL_TURN,
        Some("after:commit_publication_terminal"),
    );
    process.wait_reached("after:commit_publication_terminal");
    process.sigkill();

    let durable = lab.durable();
    assert!(has_p(&durable));
    assert!(!has_c(&durable));
    let streams = durable.unsettled_publications();
    assert!(streams[0].reached_publication_terminal(), "U committed");
    assert_publication_implication(&durable);

    let report = durable.recover();
    assert_eq!(report.reconciliation().discarded_publications.len(), 1);
    assert_eq!(durable.unsettled_publications(), []);
    assert!(durable.transcript().iter().any(|entry| matches!(
        &entry.item,
        TranscriptItem::Message { message: MessageBlock::Assistant(message) } if message.aborted
    )));
    assert!(!has_c(&durable) && !has_tool_start(&durable));
}

#[test]
fn terminal_only_publication_settles_atomically() {
    let lab = Lab::new();
    let gate = "after:settle_model_turn";
    let mut process = lab.spawn(child::TERMINAL_ONLY_TURN, Some(gate));
    process.wait_reached(gate);
    process.sigkill();
    let durable = lab.durable();
    assert!(has_p(&durable) && has_c(&durable));
    assert_eq!(
        durable.unsettled_publications(),
        [] as [crate::publication::frame::PublicationStreamRecord; 0]
    );
    assert_eq!(
        shapes(&durable.canonical()),
        vec!["user", "context", "context", "assistant"]
    );
    assert_publication_implication(&durable);
    let report = durable.recover();
    assert_eq!(
        report.attempt_class(),
        &AttemptRecoveryClass::AlreadyTerminal
    );
    assert_eq!(report.publication_classes(), []);
}

#[test]
fn first_publication_write_killed_before_commit_leaves_no_empty_audit() {
    for (scenario, gate) in [
        (child::HELD_TEXT, "before:stage_publication_frames"),
        (child::TERMINAL_ONLY_TURN, "after:commit_model_turn_start"),
        (
            child::TERMINAL_ONLY_TURN,
            "during:model_settlement_provider",
        ),
        (child::TERMINAL_ONLY_TURN, "during:model_settlement_frames"),
        (
            child::TERMINAL_ONLY_TURN,
            "during:model_settlement_canonical",
        ),
    ] {
        let lab = Lab::new();
        let mut process = lab.spawn(scenario, Some(gate));
        process.wait_reached(gate);
        process.sigkill();
        let durable = lab.durable();
        assert!(
            durable.has_event(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. })),
            "request start at {gate}"
        );
        assert!(
            !has_p(&durable) && !has_c(&durable),
            "uncommitted output at {gate}"
        );
        assert!(
            durable.unsettled_publications().is_empty(),
            "first stream admission rolled back at {gate}"
        );
        for _ in 0..2 {
            let report = durable.recover();
            assert!(
                report.publication_classes().is_empty(),
                "no output to audit at {gate}"
            );
            assert!(!has_c(&durable) && !has_tool_start(&durable));
            assert_publication_implication(&durable);
        }
    }
}

#[test]
fn c_committed_settles_canonically_without_an_audit() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::TEXT_TURN, Some("after:settle_model_turn"));
    process.wait_reached("after:settle_model_turn");
    process.sigkill();

    let durable = lab.durable();
    assert!(has_p(&durable) && has_c(&durable));
    assert!(
        durable.unsettled_publications().is_empty(),
        "C settles the stream"
    );
    assert_publication_implication(&durable);

    let report = durable.recover();
    assert!(
        report.publication_classes().is_empty(),
        "an accepted stream never terminalizes as an audit"
    );
}

#[test]
fn no_boundary_creates_u_without_p_or_c_without_u() {
    for gate in [
        "after:commit_model_turn_start",
        "during:model_settlement_provider",
        "during:model_settlement_frames",
        "during:model_settlement_canonical",
        "before:settle_model_turn",
        "after:settle_model_turn",
    ] {
        let lab = Lab::new();
        let mut process = lab.spawn(child::TEXT_TURN, Some(gate));
        process.wait_reached(gate);
        process.sigkill();

        let durable = lab.durable();
        assert_publication_implication(&durable);
        let committed = gate == "after:settle_model_turn";
        assert_eq!(has_p(&durable), committed, "provider at {gate}");
        assert_eq!(has_c(&durable), committed, "canonical at {gate}");
        assert_eq!(
            durable.has_event(|event| matches!(event, RuntimeEvent::AttemptCompleted { .. })),
            committed,
            "terminal at {gate}"
        );
        durable.recover();
        assert_publication_implication(&durable);
    }
}

#[test]
fn an_uncommitted_proposal_never_becomes_an_execution() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::TOOL_TURN, Some("before:settle_model_turn"));
    process.wait_reached("before:settle_model_turn");
    process.sigkill();

    let durable = lab.durable();
    assert!(!has_p(&durable));
    assert!(!has_c(&durable));
    assert!(!has_tool_start(&durable), "no execution started before C");

    let report = durable.recover();
    assert_eq!(report.publication_classes().len(), 0);
    assert!(
        !has_tool_start(&durable),
        "recovery never authorizes a held proposal"
    );
    assert!(
        tool_results(&durable.canonical()).is_empty(),
        "an audited proposal has no canonical result slot to repair"
    );
}

#[test]
fn kill_before_tool_execution_start_authorizes_nothing() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::TOOL_TURN,
        Some("before:event:tool_execution_started"),
    );
    process.wait_reached("before:event:tool_execution_started");
    process.sigkill();

    let durable = lab.durable();
    assert!(!has_tool_start(&durable));
    let report = durable.recover();
    assert_eq!(report.reconciliation().repaired_tool_results.len(), 0);
    assert_eq!(tool_results(&durable.canonical()).len(), 0);
    assert!(!has_c(&durable));
    assert!(!has_tool_start(&durable));
}

#[test]
fn recovery_never_repeats_an_external_append_with_or_without_a_committed_result() {
    for (gate, effect, outcome) in [
        ("before:event:tool_execution_started", "", None),
        ("after:event:tool_execution_started", "", Some(false)),
        ("before:event:tool_execution_completed", "x", Some(false)),
        ("after:event:tool_execution_completed", "x", Some(true)),
    ] {
        let lab = Lab::new();
        let counter = lab.workspace().join("effects");
        std::fs::write(&counter, "").unwrap();
        let mut initial = lab.spawn(child::TOOL_EFFECT, Some(gate));
        initial.wait_reached(gate);
        initial.sigkill();
        assert_eq!(std::fs::read_to_string(&counter).unwrap(), effect, "{gate}");
        for restart in 1..=2 {
            let mut reopened = lab.spawn(child::RESUME_IDLE, None);
            let resume = reopened.wait_note_prefixed("recovery:");
            reopened.sigkill();
            let durable = lab.durable();
            assert_eq!(
                std::fs::read_to_string(&counter).unwrap(),
                effect,
                "{gate}, restart {restart}"
            );
            assert_eq!(
                durable.count_events(|event| matches!(
                    event,
                    RuntimeEvent::ToolExecutionStarted { .. }
                )),
                usize::from(outcome.is_some()),
                "{gate}"
            );
            assert_eq!(
                durable.count_events(|event| matches!(
                    event,
                    RuntimeEvent::ToolExecutionCompleted { .. }
                )),
                usize::from(outcome == Some(true)),
                "{gate}"
            );
            let results = tool_results(&durable.canonical());
            match outcome {
                None => assert_eq!(results, []),
                Some(known) => {
                    assert_eq!(results.len(), 1, "{gate}, restart {restart}");
                    if known {
                        assert_eq!(results[0].1, ToolExecutionStatus::Success);
                    } else {
                        assert!(matches!(
                            results[0].1,
                            ToolExecutionStatus::OutcomeUnknown { .. }
                        ));
                        if restart == 1 {
                            assert_eq!(resume, "recovery:BlockedIndeterminate");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn started_tool_with_unknown_outcome_stays_unknown() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::TOOL_TURN, Some("after:event:tool_execution_started"));
    process.wait_reached("after:event:tool_execution_started");
    process.sigkill();

    let durable = lab.durable();
    assert!(has_tool_start(&durable));
    assert!(
        !durable.has_event(|event| matches!(
            event,
            RuntimeEvent::ToolExecutionCompleted { .. } | RuntimeEvent::ToolExecutionFailed { .. }
        )),
        "no outcome is durable"
    );

    let report = durable.recover();
    assert!(matches!(
        report.attempt_class(),
        AttemptRecoveryClass::IndeterminateExternalOutcome { .. }
    ));
    assert_eq!(report.resume(), ResumeDisposition::BlockedIndeterminate);
    let canonical = durable.canonical();
    let results = tool_results(&canonical);
    assert_eq!(results.len(), 1);
    assert!(matches!(
        &results[0].1,
        ToolExecutionStatus::OutcomeUnknown { .. }
    ));
    assert!(
        !format!("{canonical:?}").contains("R1 note body"),
        "an unknown outcome is never reconstructed from workspace state"
    );
}

#[test]
fn known_tool_outcome_is_preserved_into_the_canonical_slot() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::TOOL_TURN,
        Some("after:event:tool_execution_completed"),
    );
    process.wait_reached("after:event:tool_execution_completed");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(tool_results(&durable.canonical()).len(), 1);
    assert_eq!(
        durable.count_events(|e| matches!(e, RuntimeEvent::TurnStarted)),
        2
    );
    let report = durable.recover();
    assert!(matches!(
        report.attempt_class(),
        AttemptRecoveryClass::ExternalOutcomeKnown { .. }
    ));
    let canonical = durable.canonical();
    let results = tool_results(&canonical);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].1, ToolExecutionStatus::Success);
    assert!(
        format!("{canonical:?}").contains("R1 note body"),
        "the canonical batch retains the exact durable outcome"
    );
    assert_eq!(
        durable.count_events(|event| matches!(event, RuntimeEvent::ToolExecutionStarted { .. })),
        1,
        "recovery never re-executes the tool"
    );
}

#[test]
fn native_questionnaire_rejoins_its_occurrence_across_answer_commit_and_delivery() {
    for (gate, committed) in [
        ("before:interaction:interaction_settled", false),
        ("after:interaction:interaction_settled", true),
        ("before:event:tool_execution_completed", true),
    ] {
        let lab = Lab::new();
        lab.write_runtime_config(true);
        let mut first = lab.spawn(child::QUESTION_START, Some(gate));
        first.wait_reached(gate);
        first.sigkill();
        let decisions = |store: &Durable| {
            store.count_events(|event| matches!(event, RuntimeEvent::InteractionSettled { .. }))
        };
        assert_eq!(decisions(&lab.durable()), usize::from(committed), "{gate}");

        let mut resumed = lab.spawn(child::QUESTION_RESUME, None);
        resumed.wait_note("settled");
        resumed.sigkill();
        let mut reopened = lab.spawn(child::COMPOSE_ONLY, None);
        assert_eq!(reopened.wait_note_prefixed("compose:"), "compose:ok");
        reopened.sigkill();

        let durable = lab.durable();
        assert_eq!(decisions(&durable), 1, "{gate}");
        assert_eq!(
            durable
                .count_events(|event| matches!(event, RuntimeEvent::InteractionRequested { .. })),
            1,
            "{gate}"
        );
        assert_eq!(
            durable
                .count_events(|event| matches!(event, RuntimeEvent::ToolExecutionCompleted { .. })),
            1,
            "{gate}"
        );
        assert_eq!(
            durable.count_events(|event| matches!(event, RuntimeEvent::AttemptCompleted { .. })),
            1,
            "{gate}"
        );
        let messages = durable.canonical();
        assert_eq!(
            messages
                .iter()
                .filter(
                    |m| matches!(m, MessageBlock::User(user) if user.kind == InboundKind::Message)
                )
                .count(),
            1
        );
        let results = messages
            .iter()
            .filter(|m| matches!(m, MessageBlock::Tool(_)))
            .collect::<Vec<_>>();
        assert_eq!(results.len(), 1, "{gate}");
        let output = serde_json::to_string(results[0]).unwrap();
        assert_eq!(
            output.contains("initial-route"),
            committed,
            "{gate}: {output}"
        );
        assert_eq!(
            output.contains("replacement-route"),
            !committed,
            "{gate}: {output}"
        );
    }
}

#[test]
fn a_pending_interaction_leaves_a_requested_audit_and_nothing_else() {
    let lab = Lab::new();
    lab.write_runtime_config(true);
    let mut process = lab.spawn(child::TOOL_APPROVAL_PENDING, None);
    process.wait_note("interaction-pending");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(
        durable.count_events(|event| matches!(event, RuntimeEvent::InteractionRequested { .. })),
        1
    );
    assert!(
        !durable.has_event(|event| matches!(event, RuntimeEvent::InteractionSettled { .. })),
        "an unanswered waiter never settles"
    );
    assert!(!has_tool_start(&durable), "the tool never started");

    durable.recover();
    assert!(
        !durable.has_event(|event| matches!(event, RuntimeEvent::InteractionSettled { .. })),
        "recovery never invents a settlement"
    );

    let mut resumed = lab.spawn(child::COLD_RESUME, None);
    resumed.resume_until("settled");
    resumed.sigkill();
    let durable = lab.durable();
    assert_eq!(
        durable.count_events(|event| matches!(event, RuntimeEvent::InteractionRequested { .. })),
        1,
        "no pending waiter is recreated"
    );
    assert!(
        !has_tool_start(&durable),
        "no tool auto-executes after reopen"
    );
    assert!(
        durable
            .transcript()
            .iter()
            .any(|entry| matches!(entry.item, TranscriptItem::InteractionRequested { .. })),
        "the requested audit remains historical transcript evidence"
    );
}

#[test]
fn a_settled_approval_never_authorizes_a_later_execution() {
    let lab = Lab::new();
    lab.write_runtime_config(true);
    let mut process = lab.spawn(
        child::TOOL_APPROVAL,
        Some("before:event:tool_execution_started"),
    );
    process.wait_reached("before:event:tool_execution_started");
    process.sigkill();

    let durable = lab.durable();
    let requested = durable
        .sequence_of(|event| matches!(event, RuntimeEvent::InteractionRequested { .. }))
        .expect("a requested audit");
    let settled = durable
        .sequence_of(|event| matches!(event, RuntimeEvent::InteractionSettled { .. }))
        .expect("a settled audit");
    assert!(requested < settled, "requested commits before settled");
    assert!(
        !has_tool_start(&durable),
        "the settlement precedes an execution start that never committed"
    );
    durable.recover();

    let mut resumed = lab.spawn(child::COLD_RESUME, None);
    resumed.resume_until("settled");
    resumed.sigkill();
    let durable = lab.durable();
    assert!(
        !has_tool_start(&durable),
        "the historical approval authorizes nothing after reopen"
    );
    assert_eq!(
        durable.count_events(|event| matches!(event, RuntimeEvent::InteractionSettled { .. })),
        1,
        "the audit stays exactly one historical fact"
    );
}

#[test]
fn kill_during_the_compaction_summary_keeps_the_old_surface() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::COMPACTION, None);
    process.wait_note("settled");
    process.resume();
    process.wait_note("summary-in-flight");
    process.sigkill();

    let durable = lab.durable();
    assert!(
        !durable.has_event(|event| matches!(event, RuntimeEvent::CompactionCompleted { .. })),
        "no compaction committed"
    );
    assert_eq!(
        shapes(&durable.surface()),
        vec!["user", "context", "context", "assistant"],
        "the pre-compaction Surface is still authoritative"
    );
}

#[test]
fn auxiliary_dispatch_crashes_preserve_uncertainty_without_cold_replay() {
    use crate::model::ModelRequestOwner;
    for gate in [
        Some("after:auxiliary_request_start_confirmed"),
        Some("after:auxiliary_dispatch_granted"),
        None,
    ] {
        let lab = Lab::new();
        let mut process = lab.spawn(child::COMPACTION, gate);
        process.wait_note("settled");
        process.resume();
        if let Some(gate) = gate {
            process.wait_reached(gate);
        } else {
            process.wait_note("summary-in-flight");
        }
        process.sigkill();
        let original = {
            let durable = lab.durable();
            let journal = durable.journal();
            let calls = journal
                .iter()
                .filter_map(|event| match &event.event {
                    RuntimeEvent::AuxiliaryCallStarted { call_id, .. } => Some(call_id.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(calls.len(), 1);
            let cut = durable.store().auxiliary_audit_cut().unwrap();
            let call = durable
                .store()
                .load_auxiliary_call(&calls[0], cut)
                .unwrap()
                .unwrap();
            assert_eq!(
                call.outcome, None,
                "process death cannot invent a settled Call"
            );
            let requests = durable
                .store()
                .read_auxiliary_call_requests(&calls[0], cut, None, 32)
                .unwrap();
            assert_eq!(requests.len(), 1);
            assert!(requests[0].terminal_sequence.is_none());
            assert!(
                requests[0].request_evidence.is_none(),
                "Started alone cannot prove remote execution or completion"
            );
            assert_eq!(journal.iter().filter(|event| matches!(&event.event,
                RuntimeEvent::ModelRequestStarted { owner: ModelRequestOwner::Auxiliary { call_id, .. }, request_id, .. }
                    if call_id == &calls[0] && request_id == &requests[0].request_id)).count(), 1);
            assert!(
                !durable
                    .has_event(|event| matches!(event, RuntimeEvent::CompactionCompleted { .. }))
            );
            journal
        };
        let mut reopened = lab.spawn(child::AUXILIARY_REOPEN, None);
        reopened.wait_note("auxiliary-reopen:idle:shutdown-ok");
        reopened.sigkill();
        assert_eq!(
            lab.durable().journal(),
            original,
            "recovery never re-enters the old RequestId or fabricates a terminal"
        );
    }
}

fn assert_reopened_history(lab: &Lab, first: Durable, compacted: bool) {
    let canonical = first.canonical();
    let scope = first.store().capture_history_scope().unwrap();
    assert_eq!(scope.is_compacted(), compacted);
    let checkpoint = first
        .store()
        .projection_head()
        .unwrap()
        .map(|head| head.candidate.checkpoint_id);
    assert_eq!(scope.checkpoint_id, checkpoint);
    drop(first);
    for _ in 0..2 {
        let reopened = lab.durable();
        let store = reopened.store();
        let current = store.capture_history_scope().unwrap();
        assert_eq!(current, scope);
        let page = store
            .read_history_range(&current, None, None, None, 2)
            .unwrap();
        assert!(page.has_more && page.next_after_ordinal == Some(2));
        let last = store
            .read_history_range(&current, None, None, page.next_after_ordinal, 2)
            .unwrap();
        assert!(!last.has_more && last.next_after_ordinal.is_none());
        let records: Vec<_> = page.records.into_iter().chain(last.records).collect();
        assert_eq!(records.len(), canonical.len());
        for (i, (row, message)) in records.iter().zip(&canonical).enumerate() {
            assert_eq!(&row.message_id, message.id());
            assert_eq!(&row.message, message);
            assert_eq!(row.message_ordinal, u64::try_from(i + 1).unwrap());
            assert_eq!(row.active, !compacted || i > 0);
        }
        let tail = store.read_history_tail(&current, 4).unwrap();
        assert_eq!(tail.records, records[..usize::from(compacted)]);
    }
}

#[test]
fn compaction_checkpoint_receipt_and_activation_are_atomic() {
    let before = Lab::new();
    let mut process = before.spawn(child::COMPACTION, Some("before:commit_projection"));
    process.wait_note("settled");
    process.resume();
    process.wait_note("summary-in-flight");
    process.resume();
    process.wait_reached("before:commit_projection");
    process.sigkill();
    let durable = before.durable();
    assert!(!durable.has_event(|event| matches!(event, RuntimeEvent::CompactionCompleted { .. })));
    assert_eq!(
        shapes(&durable.surface()),
        vec!["user", "context", "context", "assistant"]
    );
    let ledger_before = shapes(&durable.canonical());
    assert_reopened_history(&before, durable, false);

    let after = Lab::new();
    let mut process = after.spawn(child::COMPACTION, Some("after:commit_projection"));
    process.wait_note("settled");
    process.resume();
    process.wait_note("summary-in-flight");
    process.resume();
    process.wait_reached("after:commit_projection");
    process.sigkill();
    let durable = after.durable();
    assert_eq!(
        durable.count_events(|event| matches!(event, RuntimeEvent::CompactionCompleted { .. })),
        1,
        "exactly one compaction fact"
    );
    assert_one_summary_with_retained_originals(&durable);
    let ledger_after = shapes(&durable.canonical());
    assert_eq!(
        &ledger_after[..ledger_before.len()],
        &ledger_before[..],
        "the historical Ledger prefix is untouched by checkpoint commit"
    );
    assert_eq!(
        ledger_after, ledger_before,
        "compaction adds no canonical message"
    );
    let head = durable.store().projection_head().unwrap().unwrap();
    assert!(matches!(
        &head.candidate.items.first().unwrap().message,
        rustx::context::checkpoint::CheckpointMessage::Derived(_)
    ));
    assert_eq!(
        durable
            .store()
            .projection_timeline(rustx::context::checkpoint::ProjectionActivationId(0), 64)
            .unwrap()
            .len(),
        1
    );
    assert_reopened_history(&after, durable, true);
}

#[test]
fn compaction_never_refreshes_resource_derived_authority() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::COMPACTION, None);
    process.wait_note("settled");
    lab.write_project_instructions("R2 project instructions.");
    lab.write_skill_frontmatter("alpha", "R2 alpha summary");
    process.resume();
    process.wait_note("summary-in-flight");
    process.resume();
    let outcome = process.wait_note_prefixed("compaction:");
    assert_eq!(outcome, "compaction:ok");
    process.wait_note("post-compaction-settled");
    process.sigkill();

    let durable = lab.durable();
    let snapshots = durable.request_snapshots();
    assert!(
        snapshots.len() >= 2,
        "one request before and one after compaction"
    );
    let frozen_prompt = |index: usize, summaries: usize| {
        let request = durable
            .store()
            .reconstruct_model_request(&snapshots[index].request_id)
            .unwrap();
        assert_eq!(
            request
                .messages
                .iter()
                .filter(|item| matches!(item, crate::model::ModelInputMessage::Derived(_)))
                .count(),
            summaries
        );
        request.effective_system_prompt
    };
    let first = frozen_prompt(0, 0);
    let last = frozen_prompt(snapshots.len() - 1, 1);
    assert!(first.contains("R1 project instructions."));
    assert!(first.contains("R1 alpha summary"));
    assert_eq!(
        first, last,
        "compaction neither refreshed nor removed resource-derived System authority"
    );
    assert_eq!(
        snapshots[0].runtime_resource_revision,
        snapshots[snapshots.len() - 1].runtime_resource_revision,
        "compaction is not a configuration publication boundary"
    );
}

#[test]
fn live_external_edits_never_expose_a_new_generation() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::LIVE_RESOURCE_EDIT, None);
    process.wait_note("first-attempt-settled");
    lab.write_project_instructions("R2 project instructions.");
    lab.write_skill("alpha", "R2 alpha summary", "R2 alpha body");
    lab.write_divergent_full_access_config();
    process.resume();
    process.wait_note("settled");
    process.sigkill();

    let durable = lab.durable();
    let snapshots = durable.request_snapshots();
    assert_eq!(snapshots.len(), 3, "one R1 request, then two more");
    let first = system_prompt(&durable, 0);
    assert!(first.contains("R1 project instructions."));
    assert!(first.contains("R1 alpha summary"));
    assert!(
        !first.contains("Execution permission mode:"),
        "permission reminders never enter the System prompt"
    );
    let first_generation = &first;
    for index in 1..snapshots.len() {
        assert_eq!(
            &system_prompt(&durable, index),
            first_generation,
            "request {index} still sends the R1 generation"
        );
        assert_eq!(
            tool_names(&durable, index),
            tool_names(&durable, 0),
            "request {index} still sends the R1 Tool definitions"
        );
        assert_eq!(
            snapshots[index].runtime_resource_revision, snapshots[0].runtime_resource_revision,
            "request {index} is pinned to the same resource generation"
        );
    }

    assert!(
        format!("{:?}", durable.canonical()).contains("R2 alpha body"),
        "a later native Read observes the current SKILL.md body"
    );
}

#[test]
fn cold_resume_uses_current_resources_and_preserves_history() {
    let lab = Lab::new();
    let mut first = lab.spawn(child::TEXT_TURN, None);
    first.wait_note("settled");
    first.sigkill();

    let durable = lab.durable();
    let historical_ledger = durable.canonical();
    let historical_transcript = durable.transcript();
    let historical_snapshot = durable
        .request_snapshots()
        .into_iter()
        .next()
        .expect("the R1 request snapshot");
    assert!(
        historical_snapshot
            .effective_system_prompt
            .contains("R1 project instructions.")
    );

    lab.write_project_instructions("R2 project instructions.");
    lab.write_skill("alpha", "R2 alpha summary", "R2 alpha body");

    let mut second = lab.spawn(child::COLD_RESUME_READ, None);
    let recovery = second.wait_note_prefixed("recovery:");
    assert!(
        recovery.contains("PendingInboundOnly"),
        "the settled conversation reopens with nothing outstanding: {recovery}"
    );
    second.wait_note("settled");
    second.sigkill();

    let durable = lab.durable();
    let snapshots = durable.request_snapshots();
    assert!(snapshots.len() >= 2);
    let fresh = system_prompt(&durable, 1);
    assert!(fresh.contains("R2 project instructions."));
    assert!(fresh.contains("R1 alpha summary"));
    assert!(!fresh.contains("R2 alpha summary"));

    assert_eq!(
        snapshots[0].effective_system_prompt,
        historical_snapshot.effective_system_prompt
    );
    assert_eq!(
        snapshots[0].tool_definitions,
        historical_snapshot.tool_definitions
    );

    let ledger = durable.canonical();
    let updates = status_texts(&ledger[historical_ledger.len()..]);
    assert_eq!(
        updates
            .iter()
            .filter(|text| text.contains("R2 alpha summary"))
            .count(),
        1,
        "the resumed conversation announces the changed Skill once"
    );
    assert_eq!(&ledger[..historical_ledger.len()], &historical_ledger[..]);
    let transcript = durable.transcript();
    assert_eq!(
        &transcript[..historical_transcript.len()],
        &historical_transcript[..]
    );
    assert!(
        !ledger
            .iter()
            .skip(historical_ledger.len())
            .any(|message| format!("{message:?}").contains("project instructions")),
        "no synthetic R1-to-R2 replacement message is appended"
    );
    assert!(
        format!("{ledger:?}").contains("R2 alpha body"),
        "the new Read observed the current body"
    );
}

#[test]
fn a_deleted_skill_leaves_history_by_value_and_reads_as_an_error() {
    let lab = Lab::new();
    let mut first = lab.spawn(child::COLD_RESUME_READ, None);
    first.resume_until("settled");
    first.sigkill();
    let durable = lab.durable();
    let historical = durable.canonical();
    assert!(
        format!("{historical:?}").contains("R1 alpha summary body"),
        "the historical ToolResult captured the R1 body"
    );

    lab.remove_skill("alpha");
    let mut second = lab.spawn(child::COLD_RESUME_READ, None);
    second.resume_until("settled");
    second.sigkill();

    let durable = lab.durable();
    let ledger = durable.canonical();
    assert_eq!(
        &ledger[..historical.len()],
        &historical[..],
        "reload never rewrites an old ToolResult"
    );
    let results = tool_results(&ledger);
    assert!(
        matches!(
            results.last(),
            Some((_, ToolExecutionStatus::Failed { .. }))
        ),
        "the deleted Skill reads as a normal read error: {results:?}"
    );
}

#[test]
fn invalid_current_resources_fail_runtime_creation() {
    let lab = Lab::new();
    let mut first = lab.spawn(child::TEXT_TURN, None);
    first.wait_note("settled");
    first.sigkill();
    let snapshots_before = lab.durable().request_snapshots().len();

    std::fs::write(lab.root().join("rustx.toml"), "{ not json").expect("corrupt the config");
    let mut second = lab.spawn(child::COMPOSE_ONLY, None);
    let outcome = second.wait_note_prefixed("compose:");
    second.sigkill();
    assert!(
        outcome.starts_with("compose:err"),
        "runtime creation fails explicitly: {outcome}"
    );

    assert_eq!(
        lab.durable().request_snapshots().len(),
        snapshots_before,
        "no request was admitted under a fallback generation"
    );
}

#[test]
fn death_before_the_first_request_leaves_no_resource_record() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::TEXT_TURN, Some("before:commit_model_turn_start"));
    process.wait_reached("before:commit_model_turn_start");
    process.sigkill();

    let durable = lab.durable();
    assert!(
        durable.request_snapshots().is_empty(),
        "no RequestSnapshot exists"
    );
    let body = format!("{:?}", durable.canonical());
    assert!(
        !body.contains("R1 project instructions."),
        "no canonical project-instruction fact exists"
    );
    assert!(
        !body.contains("alpha summary"),
        "no canonical Skill-guidance fact exists"
    );

    lab.write_project_instructions("R2 project instructions.");
    let mut resumed = lab.spawn(child::COLD_RESUME, None);
    resumed.resume_until("settled");
    resumed.sigkill();
    assert!(system_prompt(&lab.durable(), 0).contains("R2 project instructions."));
}

#[test]
fn a_forked_lineage_cuts_the_history_and_inherits_no_durable_ownership() {
    assert_cut_lineage(child::SESSION_FORK);
}

#[test]
fn a_branched_lineage_cuts_the_history_and_inherits_no_durable_ownership() {
    assert_cut_lineage(child::SESSION_BRANCH);
}

fn assert_cut_lineage(scenario: &str) {
    let lab = Lab::new();
    let mut process = lab.spawn(scenario, None);
    let cut = process.wait_note_prefixed("cut:");
    assert_eq!(cut, "cut:ok", "the cut published: {cut}");
    process.sigkill();

    let catalog = lab.catalog();
    let active = usize::from(scenario == child::SESSION_FORK);
    let (active_session, active_node) = lab.session_node(&catalog.persisted_session_ids()[active]);
    let (source_session, source_conversation) = lab.source_lineage();
    assert_ne!(
        active_node.conversation_id, source_conversation,
        "the cut published a new lineage and made it active"
    );

    let source = lab.lineage(&source_session, &source_conversation);
    let cut_lineage = lab.lineage(&active_session, &active_node.conversation_id);

    let source_shapes = shapes(&source.canonical());
    assert_eq!(
        source_shapes
            .iter()
            .filter(|shape| **shape == "assistant-call")
            .count(),
        2,
        "both owning turns stay canonical in the source lineage"
    );
    assert_eq!(
        source.count_events(|event| matches!(
            event,
            RuntimeEvent::BackgroundExecutionCommitted { .. }
        )),
        1,
        "the source lineage owns its background execution"
    );
    assert_eq!(
        source
            .count_events(|event| matches!(event, RuntimeEvent::SubagentOwnershipCommitted { .. })),
        1,
        "the source lineage owns its subagent child"
    );

    assert_eq!(
        shapes(&cut_lineage.canonical()),
        CUT_SHAPES,
        "the seed is the exact prefix before the selected human message"
    );

    let copied = canonical_text(&cut_lineage.canonical());
    assert_copied_references(&source, &cut_lineage.canonical());
    let output_path = source
        .canonical()
        .iter()
        .find_map(|message| {
            let MessageBlock::Tool(tool) = message else {
                return None;
            };
            tool.result.content.iter().find_map(|content| {
                let crate::tools::types::ToolResultContent::Json { value } = content else {
                    return None;
                };
                value.get("full_output_path")?.as_str().map(str::to_owned)
            })
        })
        .expect("the source Accepted result owns its literal output locator");
    assert!(copied.contains(&output_path));
    let output_path = std::path::Path::new(&output_path);
    assert!(crate::tools::native::bash_operation_at(output_path).is_some());
    assert!(output_path.is_absolute());

    assert!(
        cut_lineage.journal().is_empty(),
        "a seeded lineage inherits no durable runtime fact at all: {:?}",
        cut_lineage
            .journal()
            .iter()
            .map(|envelope| &envelope.event)
            .collect::<Vec<_>>()
    );

    let report = cut_lineage.recover();
    assert_eq!(
        report.attempt_class(),
        &AttemptRecoveryClass::NotStarted,
        "a seed is history, never an attempt this lineage ran"
    );
    assert_eq!(
        report.resume(),
        ResumeDisposition::PendingInboundOnly,
        "supplied history is context, never work this lineage accepted"
    );
    assert!(
        report.background_classes().is_empty() && report.subagent_classes().is_empty(),
        "the cut lineage has no ownership to reconcile"
    );
    assert_eq!(report.highest_subagent_ordinal(), 0);
    assert_eq!(report.next_attempt_ordinal(), 0);
    assert!(
        report.reconciliation().is_empty(),
        "recovering a freshly cut lineage commits nothing"
    );

    source.recover();
    assert_eq!(
        source.count_events(|event| matches!(
            event,
            RuntimeEvent::BackgroundTerminalPublished { .. }
        )),
        1,
        "the source lineage terminalizes its own execution exactly once"
    );
    assert_eq!(
        source
            .count_events(|event| matches!(event, RuntimeEvent::SubagentTerminalPublished { .. })),
        1,
        "the source lineage terminalizes its own subagent child exactly once"
    );
    assert!(
        cut_lineage.journal().is_empty(),
        "recovering the source never writes a fact into the cut lineage"
    );
}

/// Death **inside** the lineage publication, on both sides of its visibility
/// commit.
///
/// The cut rows above prove what a completed publication leaves behind. This
/// one proves the publication is atomic in the first place, which is a
/// different claim: `prepare_*` seeds the destination database on disk
/// **before** the catalog transaction, so between the two there is a real
/// window in which a fully-formed conversation exists that nothing names.
///
/// The catalog visibility commit is a single atomic rename, so exactly two
/// durable worlds are reachable:
///
/// ```text
/// before  a seeded destination the catalog does not name
///         -> the source lineage is still active, and the seed is an inert
///            orphan: not selectable, not resumable, not recoverable
/// after   a catalog naming the complete new lineage
///         -> the destination is active and holds the whole cut prefix
/// ```
///
/// There is no third state, and in particular no half-published one — a
/// catalog naming a lineage whose database is missing or partial would be
/// unrecoverable, and that is what the ordering forbids.
#[test]
fn death_before_the_fork_visibility_commit_keeps_the_source_active() {
    assert_publication_is_atomic(child::SESSION_FORK, "before:publish_session", false);
}

#[test]
fn death_after_the_fork_visibility_commit_publishes_the_whole_lineage() {
    assert_publication_is_atomic(child::SESSION_FORK, "after:publish_session", true);
}

#[test]
fn death_before_the_branch_visibility_commit_keeps_the_source_active() {
    assert_publication_is_atomic(child::SESSION_BRANCH, "before:publish_node", false);
}

#[test]
fn death_after_the_branch_visibility_commit_publishes_the_whole_lineage() {
    assert_publication_is_atomic(child::SESSION_BRANCH, "after:publish_node", true);
}

fn assert_publication_is_atomic(scenario: &str, boundary: &str, committed: bool) {
    let lab = Lab::new();
    let mut process = lab.spawn(scenario, Some(boundary));
    process.wait_reached(boundary);
    process.sigkill();

    let (source_session, source_conversation) = lab.source_lineage();
    let (destination_session, destination_conversation) = lab.seeded_cut();
    let (active_session, active_node) = lab.session_node(if committed {
        &destination_session
    } else {
        &source_session
    });

    let seeded = lab.lineage(&destination_session, &destination_conversation);
    assert_eq!(
        shapes(&seeded.canonical()),
        CUT_SHAPES,
        "the seed is written whole before the catalog transaction, never partially"
    );
    assert!(
        seeded.journal().is_empty(),
        "the seeded lineage inherits no durable runtime fact"
    );

    if committed {
        assert_eq!(
            (active_session, active_node.conversation_id),
            (destination_session, destination_conversation),
            "the visibility commit made the whole new lineage active"
        );
        assert_eq!(
            seeded.recover().resume(),
            ResumeDisposition::PendingInboundOnly,
            "the published lineage owes nothing and is immediately resumable"
        );
    } else {
        assert_eq!(
            (active_session, active_node.conversation_id),
            (source_session.clone(), source_conversation.clone()),
            "the catalog never named the destination, so the source is still active"
        );
        assert!(
            !lab.catalog_names(&destination_conversation),
            "an uncommitted destination is named by no Session and no node"
        );
    }

    let source = lab.lineage(&source_session, &source_conversation);
    assert_eq!(
        shapes(&source.canonical())
            .iter()
            .filter(|shape| **shape == "assistant-call")
            .count(),
        2,
        "the source keeps both owning turns whichever side of the commit died"
    );
    assert_eq!(
        source.count_events(|event| matches!(
            event,
            RuntimeEvent::BackgroundExecutionCommitted { .. }
        )),
        1,
        "the source still owns exactly its own execution"
    );
    source.recover();
    assert_eq!(
        source.count_events(|event| matches!(
            event,
            RuntimeEvent::BackgroundTerminalPublished { .. }
        )),
        1,
        "the source's own execution terminalizes exactly once, in the source lineage"
    );
}

#[test]
fn a_cut_lineage_never_resolves_the_copied_source_identities() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::SESSION_FORK, None);
    assert_eq!(process.wait_note_prefixed("cut:"), "cut:ok");
    process.sigkill();

    let (source_session, source_conversation) = lab.source_lineage();
    let source = lab.lineage(&source_session, &source_conversation);
    let source_subagents = owned_subagents(&source);
    assert_eq!(source_subagents.len(), 1);
    assert!(
        source_subagents[0].starts_with(source_conversation.as_str()),
        "the source's subagent identity is scoped to the source conversation: {}",
        source_subagents[0]
    );

    let (active_session, active_node) = lab.session_node(&lab.catalog().persisted_session_ids()[1]);
    let seeded = lab.lineage(&active_session, &active_node.conversation_id);
    let seeded_history = seeded.canonical();
    let job = assert_copied_references(&source, &seeded_history);

    let mut resumed = lab.spawn(child::SESSION_RESUME, None);
    assert_eq!(
        resumed.wait_note_prefixed("recovery:"),
        "recovery:PendingInboundOnly",
        "the reopened cut lineage starts nothing on its own"
    );
    resumed.wait_note("settled");
    resumed.sigkill();

    let cut_lineage = lab.lineage(&active_session, &active_node.conversation_id);

    assert!(
        !cut_lineage
            .has_event(|event| matches!(event, RuntimeEvent::BackgroundExecutionCommitted { .. })),
        "no background ownership was adopted or relaunched from copied text"
    );
    assert!(
        !cut_lineage
            .has_event(|event| matches!(event, RuntimeEvent::SubagentOwnershipCommitted { .. })),
        "no subagent ownership was adopted or relaunched from copied text"
    );
    assert!(
        !cut_lineage.has_event(|event| matches!(
            event,
            RuntimeEvent::BackgroundTerminalPublished { .. }
                | RuntimeEvent::SubagentTerminalPublished { .. }
        )),
        "no terminal was published for work this lineage never owned — a copied \
         identity must not produce a spurious cancellation either"
    );
    assert!(
        cut_lineage.recover().background_classes().is_empty()
            && cut_lineage.recover().subagent_classes().is_empty(),
        "recovery finds no ownership to reconcile in the cut lineage"
    );

    assert_eq!(
        status_texts(&cut_lineage.canonical()),
        status_texts(&seeded_history),
        "resuming the cut cannot revive the source job"
    );
    assert_eq!(
        assert_copied_references(&source, &cut_lineage.canonical()),
        job
    );

    let source_ids = message_ids(&source.canonical());
    let cut_ids = message_ids(&cut_lineage.canonical());
    assert!(
        cut_ids.iter().all(|id| !source_ids.contains(id)),
        "a cut lineage never reuses a source MessageId: {cut_ids:?} vs {source_ids:?}"
    );
    assert_eq!(
        cut_lineage.recover().next_attempt_ordinal(),
        1,
        "exactly one attempt ran on the cut lineage, in its own ordinal domain"
    );

    assert_eq!(
        source.count_events(|event| matches!(
            event,
            RuntimeEvent::BackgroundExecutionCommitted { .. }
        )),
        1,
        "the source lineage still owns exactly its own execution"
    );
    assert_eq!(owned_subagents(&source).len(), 1);
}

fn assert_copied_references(source: &Durable, history: &[MessageBlock]) -> String {
    let journal = source.journal();
    let job = journal
        .iter()
        .find_map(|entry| match &entry.event {
            RuntimeEvent::BackgroundExecutionCommitted { job_id, .. } => Some(job_id.to_string()),
            _ => None,
        })
        .expect("source owns a Job");
    let name = journal
        .iter()
        .find_map(|entry| match &entry.event {
            RuntimeEvent::SubagentOwnershipCommitted {
                task_name: Some(name),
                ..
            } => Some(name),
            _ => None,
        })
        .expect("source owns a named Agent");
    assert!(
        status_texts(history)
            .iter()
            .all(|status| !status.contains(&format!("job {job} |"))),
        "the copied launch receipt already covers this young job"
    );
    let results = history
        .iter()
        .filter_map(|message| match message {
            MessageBlock::Tool(tool) => Some(&tool.result.content),
            _ => None,
        })
        .flatten()
        .filter_map(|content| match content {
            crate::tools::types::ToolResultContent::Json { value } => Some(value),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(results.iter().any(|value| value["job_id"] == job));
    assert!(results.iter().any(
        |value| value["native_receipts"].as_object().is_some_and(|rows| {
            rows.values().any(|row| {
                row["tool_id"] == "tool-agent__spawn" && row["result"]["agent_id"] == name.as_str()
            })
        })
    ));
    job
}

fn owned_subagents(durable: &Durable) -> Vec<String> {
    durable
        .journal()
        .into_iter()
        .filter_map(|envelope| match envelope.event {
            RuntimeEvent::SubagentOwnershipCommitted { subagent_id, .. } => {
                Some(subagent_id.to_string())
            }
            _ => None,
        })
        .collect()
}

fn message_ids(messages: &[MessageBlock]) -> Vec<String> {
    messages
        .iter()
        .map(|message| crate::conversation::message_id_of(message).to_string())
        .collect()
}

#[tokio::test]
async fn death_before_projection_observation_leaves_none_and_repairs_exactly() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::SESSION_PROJECTION, Some("after:adopt_pending_batch"));
    process.wait_reached("after:adopt_pending_batch");
    process.sigkill();

    let (session, conversation) = lab.source_lineage();
    let durable = lab.lineage(&session, &conversation);
    assert_eq!(
        durable.store().load_pending().expect("pending"),
        [] as [crate::durable::inbox::PendingInboundItem; 0]
    );
    assert_eq!(shapes(&durable.canonical()), vec!["user"]);
    let report = durable.recover();
    assert!(matches!(
        report.attempt_class(),
        AttemptRecoveryClass::AdmittedWithoutExternalStart { .. }
    ));
    assert_eq!(
        report.resume(),
        ResumeDisposition::ContinueAdoptedTurn { goal: None }
    );
    assert_eq!(lab.catalog().summary(&session).unwrap().preview, None);

    let controller = crate::local_runtime::session_controller::SessionController::open(
        &lab.root().join("private"),
    )
    .expect("reopen the dead child's Session authority");
    assert_eq!(
        controller.repair_display_preview(&session).await.unwrap(),
        crate::local_runtime::session_controller::DisplayPreviewRepair::Published
    );
    assert_eq!(
        controller
            .read_session_summary(&session)
            .await
            .unwrap()
            .preview
            .as_deref(),
        Some("the projection subject")
    );
    assert_eq!(
        durable
            .canonical()
            .iter()
            .filter(|message| matches!(
                message,
                MessageBlock::User(user) if user.kind == InboundKind::Message
            ))
            .count(),
        1,
        "repair derived the projection from the one committed boundary"
    );
}

// P10 (b): the publisher itself is frozen inside its own catalog commit —
// the `before:publish_display_preview` boundary brackets the atomic rename —
// so the catalog plane is provably untouched while the canonical boundary is
// durable. The first model request commits its own context before the
// publisher reaches the catalog boundary, and the model emits no response.
// Repair publishes the same opening line.
#[tokio::test]
async fn death_inside_the_projection_commit_is_atomic_and_repairs_exactly() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::SESSION_PROJECTION,
        Some("before:publish_display_preview"),
    );
    process.wait_reached("before:publish_display_preview");
    process.sigkill();

    let (session, conversation) = lab.source_lineage();
    let durable = lab.lineage(&session, &conversation);
    let canonical = shapes(&durable.canonical());
    assert!(
        matches!(canonical.as_slice(), ["user", "context", tail @ ..] if tail.iter().all(|kind| *kind == "context")),
        "expected one opening user boundary followed only by request context, got {canonical:?}"
    );
    assert_eq!(
        lab.catalog().summary(&session).unwrap().preview,
        None,
        "the catalog commit is atomic: frozen before it means it never happened"
    );

    let controller = crate::local_runtime::session_controller::SessionController::open(
        &lab.root().join("private"),
    )
    .expect("reopen the dead child's Session authority");
    assert_eq!(
        controller.repair_display_preview(&session).await.unwrap(),
        crate::local_runtime::session_controller::DisplayPreviewRepair::Published
    );
    assert_eq!(
        controller
            .read_session_summary(&session)
            .await
            .unwrap()
            .preview
            .as_deref(),
        Some("the projection subject")
    );
    assert_eq!(
        controller.repair_display_preview(&session).await.unwrap(),
        crate::local_runtime::session_controller::DisplayPreviewRepair::AlreadyPresent,
        "repair after repair is a no-op"
    );
}

#[test]
fn committed_background_ownership_terminalizes_exactly_once() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::BACKGROUND_TOOL,
        Some("after:event:background_execution_committed"),
    );
    process.wait_reached("after:event:background_execution_committed");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(
        durable.count_events(|event| matches!(
            event,
            RuntimeEvent::BackgroundExecutionCommitted { .. }
        )),
        1
    );
    let report = durable.recover();
    assert_eq!(report.background_classes().len(), 1);
    assert_eq!(report.reconciliation().background_terminals.len(), 1);

    let repeated = durable.recover();
    assert_eq!(
        repeated.reconciliation().background_terminals,
        [] as [crate::runtime::identity::ToolExecutionId; 0]
    );
    assert_eq!(
        durable.count_events(|event| matches!(
            event,
            RuntimeEvent::BackgroundTerminalPublished { .. }
        )),
        1
    );
}

#[test]
fn a_reopened_runtime_never_relaunches_a_dead_background_execution() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::BACKGROUND_TOOL,
        Some("after:event:background_execution_committed"),
    );
    process.wait_reached("after:event:background_execution_committed");
    process.sigkill();

    let mut resumed = lab.spawn(child::COLD_RESUME, None);
    resumed.resume_until("settled");
    resumed.sigkill();

    let durable = lab.durable();
    assert_eq!(
        durable.count_events(|event| matches!(
            event,
            RuntimeEvent::BackgroundExecutionCommitted { .. }
        )),
        1,
        "no second ownership is committed"
    );
    assert_eq!(
        durable.count_events(|event| matches!(
            event,
            RuntimeEvent::BackgroundTerminalPublished { .. }
        )),
        1,
        "the unresolved ownership publishes exactly one terminal"
    );
}

#[test]
fn historical_status_and_history_never_revive_background_ownership() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::BACKGROUND_STATUS, None);
    process.wait_note("settled");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(
        shapes(&durable.canonical()),
        vec![
            "user",
            "context",
            "context",
            "assistant-call",
            "tool",
            "assistant",
            "user",
            "assistant",
        ],
        "the second turn contributes no new status while the prior one remains visible"
    );
    let before = status_texts(&durable.canonical());
    assert_eq!(before.len(), 1);
    assert!(
        !before[0].contains("Background jobs:"),
        "a newly launched job has no due reminder"
    );

    let mut resumed = lab.spawn(child::COLD_RESUME, None);
    resumed.resume_until("settled");
    resumed.sigkill();

    let durable = lab.durable();
    let after = status_texts(&durable.canonical());
    assert_eq!(
        after, before,
        "the reopened process admits no status fact while the visible generations remain fresh"
    );
    assert_eq!(
        durable.count_events(|event| matches!(
            event,
            RuntimeEvent::BackgroundExecutionCommitted { .. }
        )),
        1,
        "no second ownership is committed"
    );
    assert_eq!(
        durable.count_events(|event| matches!(
            event,
            RuntimeEvent::BackgroundTerminalPublished { .. }
        )),
        1,
        "the dead ownership terminalizes exactly once"
    );
}

/// A durably owned subagent child, alive at the moment of process death.
///
/// The subagent plane has its own durable lifecycle — its own ownership and
/// terminal facts, its own recovery evidence, its own ordinal domain, and its
/// own reconciliation — so it is proven directly rather than by analogy with
/// the background rows. The child process is real, in this test's process
/// group, and never answers: it is durably owned and unsettled exactly when
/// the `SIGKILL` lands.
#[test]
fn committed_subagent_ownership_terminalizes_exactly_once() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::SUBAGENT_TOOL,
        Some("after:event:subagent_ownership_committed"),
    );
    process.wait_reached("after:event:subagent_ownership_committed");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(
        durable
            .count_events(|event| matches!(event, RuntimeEvent::SubagentOwnershipCommitted { .. })),
        1,
        "exactly one ownership fact crossed the durable boundary"
    );
    assert_eq!(
        durable
            .count_events(|event| matches!(event, RuntimeEvent::SubagentTerminalPublished { .. })),
        0,
        "the owned child never settled before the kill"
    );

    let report = durable.recover();
    assert_eq!(
        report.subagent_classes().len(),
        1,
        "the owned-but-unsettled child is recovery evidence in its own right"
    );
    assert_eq!(
        report.reconciliation().subagent_terminals.len(),
        1,
        "recovery terminalizes the interrupted child exactly once"
    );
    assert!(
        report.highest_subagent_ordinal() >= 1,
        "the durable subagent ordinal domain is recovered for reseeding"
    );

    let repeated = durable.recover();
    assert!(
        repeated.reconciliation().subagent_terminals.is_empty(),
        "a repeated recovery re-terminalizes nothing"
    );
    assert!(
        repeated.subagent_classes().is_empty(),
        "the settled child leaves the unresolved working set"
    );
    assert_eq!(
        durable
            .count_events(|event| matches!(event, RuntimeEvent::SubagentTerminalPublished { .. })),
        1,
        "exactly one terminal publication exists after any number of restarts"
    );
}

#[test]
fn subagent_terminal_publication_is_atomic() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::SUBAGENT_SETTLED,
        Some("before:event:subagent_terminal_published"),
    );
    process.wait_reached("before:event:subagent_terminal_published");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(
        durable
            .count_events(|event| matches!(event, RuntimeEvent::SubagentOwnershipCommitted { .. })),
        1
    );
    assert_eq!(
        durable
            .count_events(|event| matches!(event, RuntimeEvent::SubagentTerminalPublished { .. })),
        0,
        "the publication transaction committed nothing"
    );

    let report = durable.recover();
    assert_eq!(
        report.subagent_classes().len(),
        1,
        "the unpublished child is still durably owned"
    );
    assert_eq!(report.reconciliation().subagent_terminals.len(), 1);
    assert_eq!(
        durable
            .count_events(|event| matches!(event, RuntimeEvent::SubagentTerminalPublished { .. })),
        1,
        "recovery publishes the terminal exactly once"
    );
    assert!(
        durable
            .recover()
            .reconciliation()
            .subagent_terminals
            .is_empty(),
        "and never a second time"
    );
}

#[test]
fn a_reopened_runtime_never_readopts_a_dead_subagent() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::SUBAGENT_TOOL,
        Some("after:event:subagent_ownership_committed"),
    );
    process.wait_reached("after:event:subagent_ownership_committed");
    process.sigkill();

    let historical = lab.durable().recover().highest_subagent_ordinal();

    let mut resumed = lab.spawn(child::COLD_RESUME, None);
    resumed.resume_until("settled");
    resumed.sigkill();

    let durable = lab.durable();
    assert_eq!(
        durable
            .count_events(|event| matches!(event, RuntimeEvent::SubagentOwnershipCommitted { .. })),
        1,
        "no second ownership is committed for the dead child"
    );
    assert_eq!(
        durable
            .count_events(|event| matches!(event, RuntimeEvent::SubagentTerminalPublished { .. })),
        1,
        "the interrupted child publishes exactly one terminal, once"
    );
    assert_eq!(
        durable.recover().highest_subagent_ordinal(),
        historical,
        "the reopened runtime allocates above the historical ordinal instead          of re-adopting it"
    );
}

#[test]
fn the_transcript_pages_every_durable_owner_after_process_death() {
    let tools = Lab::new();
    let mut process = tools.spawn(child::TOOL_TURN, None);
    process.wait_note("settled");
    process.sigkill();
    assert_eq!(
        tools
            .durable()
            .transcript()
            .iter()
            .filter(|entry| matches!(entry.item, TranscriptItem::Message { .. }))
            .count(),
        4,
        "user, assistant-with-call, tool result, assistant"
    );

    for gate in [
        "after:event:model_request_completed",
        "after:commit_publication_terminal",
    ] {
        let lab = Lab::new();
        let mut process = lab.spawn(child::REJECTED_TOOL_TURN, Some(gate));
        process.wait_reached(gate);
        process.sigkill();
        let durable = lab.durable();
        assert_eq!(
            durable
                .recover()
                .reconciliation()
                .discarded_publications
                .len(),
            1
        );
    }

    let interaction = Lab::new();
    interaction.write_runtime_config(true);
    let mut process = interaction.spawn(child::TOOL_APPROVAL, None);
    process.wait_note("settled");
    process.sigkill();
    let entries = interaction.durable().transcript();
    assert!(
        entries
            .iter()
            .any(|entry| matches!(entry.item, TranscriptItem::InteractionRequested { .. }))
    );
    assert!(
        entries
            .iter()
            .any(|entry| matches!(entry.item, TranscriptItem::InteractionSettled { .. }))
    );

    let compacted = Lab::new();
    let mut process = compacted.spawn(child::COMPACTION, Some("after:commit_projection"));
    process.wait_note("settled");
    process.resume();
    process.wait_note("summary-in-flight");
    process.resume();
    process.wait_reached("after:commit_projection");
    process.sigkill();
    let durable = compacted.durable();
    assert_one_summary_with_retained_originals(&durable);
    assert!(durable.store().projection_head().unwrap().is_some());
    assert!(
        durable.transcript().len() > 1,
        "retired history still pages"
    );
}

#[test]
fn client_presence_at_crash_time_changes_no_durable_result() {
    let recovered_view = |durable: Durable| {
        durable.recover();
        let mut transcript = durable.transcript();
        for entry in &mut transcript {
            if let TranscriptItem::Message {
                message: MessageBlock::User(message),
            } = &mut entry.item
            {
                message.timestamp = None;
            }
        }
        (shapes(&durable.canonical()), transcript)
    };
    let gate = "during:model_settlement_frames";

    let with_client = Lab::new();
    let mut process = with_client.spawn(child::TEXT_TURN, Some(gate));
    process.wait_reached(gate);
    process.sigkill();
    let attached = recovered_view(with_client.durable());

    let without_client = Lab::new();
    let mut process = without_client.spawn(child::TEXT_TURN_NO_CLIENT, Some(gate));
    process.wait_reached(gate);
    process.sigkill();
    let detached = recovered_view(without_client.durable());

    assert_eq!(attached, detached);
}

#[test]
fn streaming_output_and_pending_inbound_compose() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::STREAMING_INBOUND,
        Some("during:model_settlement_provider"),
    );
    process.wait_note("second-inbound-accepted");
    process.resume();
    process.wait_reached("during:model_settlement_provider");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(
        durable.store().load_pending().expect("pending").len(),
        1,
        "the inbound accepted during the stream is durable, independent work"
    );
    assert!(!has_p(&durable));
    assert_publication_implication(&durable);

    let report = durable.recover();
    assert_eq!(report.reconciliation().discarded_publications.len(), 1);
    assert_eq!(durable.unsettled_publications(), []);
    assert_eq!(report.pending_inbound(), 1, "the pending item is preserved");
    assert_eq!(
        report.resume(),
        ResumeDisposition::BlockedIndeterminate,
        "an indeterminate provider outcome blocks continuation, not acceptance"
    );
}

#[test]
fn background_capable_turn_and_streaming_publication_compose() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::BACKGROUND_TOOL, Some("before:settle_model_turn"));
    process.wait_reached("before:settle_model_turn");
    process.sigkill();

    let durable = lab.durable();
    assert_publication_implication(&durable);
    let report = durable.recover();
    assert_eq!(report.publication_classes().len(), 0);
    assert!(
        !has_tool_start(&durable),
        "no proposal became an execution before C"
    );
    assert!(
        report.background_classes().is_empty(),
        "no background ownership was ever committed before C"
    );
}

#[test]
fn settled_tool_result_and_new_inbound_compose_with_an_indeterminate_request() {
    let lab = Lab::new();
    let mut process = lab.spawn_nth(
        child::TOOL_CONTINUATION_INBOUND,
        Some("after:accept_inbound"),
        2,
    );
    process.wait_reached("after:accept_inbound");
    process.sigkill();

    let durable = lab.durable();
    let results = tool_results(&durable.canonical());
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].1, ToolExecutionStatus::Success);
    assert_eq!(durable.store().load_pending().expect("pending").len(), 1);

    let report = durable.recover();
    assert!(matches!(
        report.attempt_class(),
        AttemptRecoveryClass::IndeterminateExternalOutcome { .. }
    ));
    assert_eq!(report.resume(), ResumeDisposition::BlockedIndeterminate);
    assert_eq!(report.pending_inbound(), 1);
    assert_eq!(
        tool_results(&durable.canonical()),
        results,
        "the already-settled tool result is never repaired again"
    );
}

#[test]
fn approval_settlement_and_the_tool_start_boundary_compose() {
    let lab = Lab::new();
    lab.write_runtime_config(true);
    let mut process = lab.spawn(
        child::TOOL_APPROVAL,
        Some("after:event:tool_execution_started"),
    );
    process.wait_reached("after:event:tool_execution_started");
    process.sigkill();

    let durable = lab.durable();
    let settled = durable
        .sequence_of(|event| matches!(event, RuntimeEvent::InteractionSettled { .. }))
        .expect("a settled audit");
    let started = durable
        .sequence_of(|event| matches!(event, RuntimeEvent::ToolExecutionStarted { .. }))
        .expect("a started execution");
    assert!(
        settled < started,
        "the approval settles before any external side effect"
    );

    let report = durable.recover();
    assert_eq!(report.resume(), ResumeDisposition::BlockedIndeterminate);
    assert_eq!(
        tool_results(&durable.canonical())[0].1,
        ToolExecutionStatus::OutcomeUnknown {
            detail: "execution started, then the runtime restarted before a durable outcome was committed".to_owned(),
        }
    );
    assert_eq!(
        durable.count_events(|event| matches!(event, RuntimeEvent::InteractionSettled { .. })),
        1
    );
}

#[test]
fn goal350_process_death_after_adoption_interrupt_pauses_without_refund() {
    recovered_adopted_interrupt(child::GOAL_ROUND, child::GOAL_RECOVER_INTERRUPT, false);
}

#[test]
fn goal350_recovered_stale_goal_ref_cannot_pause_newer_authority() {
    recovered_adopted_interrupt(
        child::GOAL_ROUND,
        child::GOAL_RECOVER_STALE_INTERRUPT,
        false,
    );
}

#[test]
fn goal350_recovered_human_interrupt_does_not_pause_unrelated_goal() {
    recovered_adopted_interrupt(child::TEXT_TURN, child::HUMAN_RECOVER_INTERRUPT, false);
}

#[test]
fn goal350_recovered_interrupt_stays_paused_across_a_second_reopen() {
    recovered_adopted_interrupt(child::GOAL_ROUND, child::GOAL_RECOVER_INTERRUPT, true);
}

fn recovered_adopted_interrupt(initial: &str, resumed: &str, reopen_again: bool) {
    use crate::goal::GoalPhase;
    let lab = Lab::new();
    let mut process = lab.spawn(initial, Some("after:adopt_pending_batch"));
    process.wait_reached("after:adopt_pending_batch");
    process.sigkill();
    let before = {
        let durable = lab.durable();
        assert_eq!(
            durable.store().load_pending().unwrap(),
            [] as [crate::durable::inbox::PendingInboundItem; 0]
        );
        let events = durable.store().read_events(None, 256).unwrap().events;
        assert!(
            events
                .iter()
                .any(|e| matches!(e.event, RuntimeEvent::InboundTurnAdopted { .. }))
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e.event, RuntimeEvent::ModelRequestStarted { .. }))
        );
        let goal = durable.store().load_goal().unwrap();
        assert_eq!(
            durable.recover().resume(),
            ResumeDisposition::ContinueAdoptedTurn {
                goal: goal.as_ref().map(|g| g.reference.clone()),
            }
        );
        goal
    };
    let mut process = lab.spawn(resumed, None);
    process.wait_note("recovered-interrupt-proved");
    process.sigkill();
    let durable = lab.durable();
    let after = durable.store().load_goal().unwrap().unwrap();
    assert_eq!(
        durable.store().load_pending().unwrap(),
        [] as [crate::durable::inbox::PendingInboundItem; 0]
    );
    let events = durable.store().read_events(None, 256).unwrap().events;
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e.event, RuntimeEvent::AttemptCancelled { .. }))
            .count(),
        1
    );
    let rounds = events
        .iter()
        .filter(|e| {
            matches!(
                e.event,
                RuntimeEvent::Goal {
                    fact: crate::goal::GoalFact::RoundAdmitted { .. }
                }
            )
        })
        .count();
    if let Some(before) = before {
        assert_eq!(rounds, 1);
        assert_eq!(
            after.autonomous_rounds_consumed,
            before.autonomous_rounds_consumed
        );
        assert_eq!(after.reference.revision, before.reference.revision + 1);
        assert_eq!(
            after.phase,
            if resumed == child::GOAL_RECOVER_INTERRUPT {
                GoalPhase::Paused
            } else {
                GoalPhase::Active
            }
        );
    } else {
        assert_eq!(rounds, 0);
        assert_eq!(after.phase, GoalPhase::Active);
        assert_eq!(after.reference.revision, 1);
    }
    if reopen_again {
        drop(durable);
        let mut process = lab.spawn(child::GOAL_REOPEN_PAUSED, None);
        process.wait_note("reopened-paused-proved");
        process.sigkill();
        let durable = lab.durable();
        assert_eq!(durable.store().load_goal().unwrap(), Some(after));
        assert_eq!(
            durable.store().load_pending().unwrap(),
            [] as [crate::durable::inbox::PendingInboundItem; 0]
        );
        assert_eq!(
            durable.count_events(|event| matches!(
                event,
                RuntimeEvent::Goal {
                    fact: crate::goal::GoalFact::RoundAdmitted { .. }
                }
            )),
            1
        );
    }
}

#[test]
fn hook_gate_crash_preserves_known_evidence_without_replaying_dispatch() {
    use rustx_types::hooks::{HookDecision, HookDisposition, HookOutcome};
    for (point, started, known) in [
        ("before:hook_dispatch_claim", false, false),
        ("after:hook_dispatch_claim", false, false),
        ("after:hook_result_recorded", true, true),
    ] {
        let lab = Lab::new();
        let hooks = lab.root().join(".test-host/rustx/.agents/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::write(hooks.join("veto.toml"),br#"phase = "pre_tool_use"
deadline_seconds = 10
[handler]
type = "command"
argv = ["/bin/sh", "-c", """cat >/dev/null && echo ran >> hook-starts && printf '%s' '{"version":1,"result":{"decision":"deny","reason":"test veto"}}'"""]
"#).unwrap();
        let mut process = lab.spawn(child::TOOL_TURN, Some(point));
        process.wait_reached(point);
        process.sigkill();
        let durable = lab.durable();
        let assistant = durable
            .canonical()
            .into_iter()
            .find(|m| matches!(m, MessageBlock::Assistant(_)))
            .unwrap();
        durable.recover();
        let runs = durable
            .store()
            .read_hook_runs(&format!("{}:pre", assistant.id()))
            .unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(
            runs[0].disposition,
            Some(HookDisposition::DisplacedByRecoveryTerminal)
        );
        match (&runs[0].outcome, point) {
            (None, "before:hook_dispatch_claim")
            | (Some(HookOutcome::OutcomeUnknown), "after:hook_dispatch_claim") => {}
            (
                Some(HookOutcome::Returned {
                    reply: HookDecision::Deny { reason },
                }),
                _,
            ) if known && reason == "test veto" => {}
            other => panic!("unexpected recovered gate {other:?}"),
        }
        assert_eq!(
            durable
                .canonical()
                .iter()
                .filter(|m| matches!(m, MessageBlock::Tool(_)))
                .count(),
            1
        );
        assert_eq!(
            std::fs::read_to_string(lab.workspace().join("hook-starts")).unwrap_or_default(),
            if started { "ran\n" } else { "" }
        );
    }
}

#[test]
fn hook_prompt_recovery_preserves_the_input_id_outside_the_inbox() {
    use crate::durable::hooks::HookSubmissionStatus;
    use rustx_types::hooks::{HookDecision, HookOutcome};
    use std::io::Write as _;
    let key = format!("app-server:{}", child::PROMPT_ID);
    for (point, expired) in [
        ("before:hook_dispatch_claim", false),
        ("before:hook_dispatch_claim", true),
        ("after:hook_dispatch_claim", false),
        ("after:hook_result_recorded", false),
    ] {
        let lab = Lab::new();
        let mut document = std::fs::OpenOptions::new()
            .append(true)
            .open(lab.root().join("rustx.toml"))
            .unwrap();
        writeln!(
            document,
            "\n[phase_budget_seconds]\nuser_prompt_submit = {}",
            if expired { 0.5 } else { 30.0 }
        )
        .unwrap();
        let hooks = lab.root().join(".test-host/rustx/.agents/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::write(hooks.join("check-input.toml"),br#"phase = "user_prompt_submit"
deadline_seconds = 10
[handler]
type = "command"
argv = ["/bin/sh","-c","""cat >/dev/null && echo ran >> prompt-starts && printf '%s' '{"version":1,"result":{"decision":"deny","reason":"not accepted"}}'"""]
"#).unwrap();
        drop(document);
        let mut original = lab.spawn(child::HOOK_PROMPT, Some(point));
        original.wait_reached(point);
        original.sigkill();
        assert_eq!(
            lab.durable().store().hook_submission_status(&key).unwrap(),
            Some(HookSubmissionStatus::Checking)
        );
        if expired {
            std::thread::sleep(std::time::Duration::from_millis(501));
        }
        let mut resumed = lab.spawn(child::RESUME_HOOK_PROMPT, None);
        resumed.wait_note("prompt-rejected");
        resumed.sigkill();
        let durable = lab.durable();
        let store = durable.store();
        assert!(matches!(
            store.hook_submission_status(&key).unwrap(),
            Some(HookSubmissionStatus::Rejected { .. })
        ));
        assert!(store.lookup_inbound(&key).unwrap().is_none());
        assert_eq!(store.load_pending().unwrap(), []);
        assert_eq!(
            durable.count_events(|event| matches!(event, RuntimeEvent::AttemptStarted { .. })),
            0
        );
        let runs = store.read_hook_runs(&key).unwrap();
        assert_eq!(runs.len(), 1);
        let expected = if expired {
            HookOutcome::PhaseBudgetExhausted
        } else if point == "after:hook_dispatch_claim" {
            HookOutcome::OutcomeUnknown
        } else {
            HookOutcome::Returned {
                reply: HookDecision::Deny {
                    reason: "not accepted".into(),
                },
            }
        };
        assert_eq!(runs[0].outcome.as_ref(), Some(&expected));
        let marker =
            std::fs::read_to_string(lab.workspace().join("prompt-starts")).unwrap_or_default();
        assert_eq!(
            marker,
            if matches!(expected, HookOutcome::Returned { .. }) {
                "ran\n"
            } else {
                ""
            }
        );
    }
}

fn configure_stop_continuation(lab: &Lab) {
    let hooks = lab.root().join(".test-host/rustx/.agents/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(hooks.join("extra-step.toml"),br#"phase = "stop"
deadline_seconds = 10
[handler]
type = "command"
argv = ["/bin/sh","-c","""cat >/dev/null && echo ran >> stop-starts && printf '%s' '{"version":1,"result":{"decision":"continue_once","reason":"verify"}}'"""]
"#).unwrap();
}

#[test]
fn hook_stop_crash_resumes_the_same_attempt_without_a_new_human_turn() {
    for point in ["after:settle_model_turn", "after:hook_continuation_queued"] {
        let lab = Lab::new();
        configure_stop_continuation(&lab);
        let mut original = lab.spawn(child::TEXT_TURN, Some(point));
        original.wait_reached(point);
        original.sigkill();
        {
            let durable = lab.durable();
            assert_eq!(
                durable.count_events(|e| matches!(e, RuntimeEvent::AttemptCompleted { .. })),
                0
            );
            assert_eq!(
                durable.count_events(|e| matches!(e, RuntimeEvent::TurnCompleted)),
                1
            );
        }
        let mut resumed = lab.spawn(child::RESUME_IDLE, Some("after:settle_model_turn"));
        resumed.wait_reached("after:settle_model_turn");
        resumed.sigkill();
        let durable = lab.durable();
        assert_eq!(
            durable.count_events(|e| matches!(e, RuntimeEvent::AttemptStarted { .. })),
            1
        );
        assert_eq!(
            durable.count_events(|e| matches!(e, RuntimeEvent::AttemptCompleted { .. })),
            1
        );
        assert_eq!(
            durable.count_events(|e| matches!(e, RuntimeEvent::ModelRequestStarted { .. })),
            2
        );
        assert_eq!(
            std::fs::read_to_string(lab.workspace().join("stop-starts")).unwrap(),
            "ran\n"
        );
    }
}

#[test]
fn hook_stop_reopened_queued_continuation_yields_to_cancellation_and_human_steering() {
    use rustx_types::hooks::HookDisposition;
    for (scenario, disposition, starts) in [
        (
            child::RESUME_STOP_CANCEL,
            HookDisposition::DisplacedByCancellation,
            1,
        ),
        (
            child::RESUME_STOP_STEER,
            HookDisposition::DisplacedBySteering,
            2,
        ),
    ] {
        let lab = Lab::new();
        configure_stop_continuation(&lab);
        let point = "after:hook_continuation_queued";
        let mut original = lab.spawn(child::TEXT_TURN, Some(point));
        original.wait_reached(point);
        original.sigkill();
        let mut recovered = lab.spawn(scenario, None);
        recovered.wait_note("stop-settled");
        recovered.sigkill();
        let durable = lab.durable();
        assert_eq!(
            durable.count_events(|e| matches!(e, RuntimeEvent::AttemptStarted { .. })),
            1
        );
        assert_eq!(
            durable.count_events(|e| matches!(e, RuntimeEvent::ModelRequestStarted { .. })),
            starts
        );
        assert_eq!(
            durable.count_events(|e| matches!(
                e,
                RuntimeEvent::AttemptCompleted { .. } | RuntimeEvent::AttemptCancelled { .. }
            )),
            1
        );
        assert_eq!(
            durable.count_events(
                |e| matches!(e,RuntimeEvent::HookRunSettled{disposition:d,..} if *d==disposition)
            ),
            1
        );
        assert!(!durable.canonical().iter().any(|m|matches!(m,MessageBlock::User(u) if
            u.kind==crate::message::types::InboundKind::Context(crate::message::types::ContextKind::HookContinuation))));
        assert_eq!(
            std::fs::read_to_string(lab.workspace().join("stop-starts")).unwrap(),
            "ran\n"
        );
    }
}

#[test]
fn hook_stop_first_failure_skips_the_continuation_rule_live_and_after_owner_death() {
    use rustx_types::hooks::{HookDisposition, HookOutcome};
    for crash in [false, true] {
        let lab = Lab::new();
        let hooks = lab.root().join(".test-host/rustx/.agents/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::write(
            hooks.join("a-fails.toml"),
            br#"phase = "stop"
deadline_seconds = 10
[handler]
type = "command"
argv = ["/bin/sh","-c","cat >/dev/null && exit 1"]
"#,
        )
        .unwrap();
        std::fs::write(hooks.join("extra-step.toml"),br#"phase = "stop"
deadline_seconds = 10
[handler]
type = "command"
argv = ["/bin/sh","-c","""cat >/dev/null && echo ran >> forbidden-stop && printf '%s' '{"version":1,"result":{"decision":"continue_once","reason":"verify"}}'"""]
"#).unwrap();
        let point = "after:hook_dispatch_claim";
        let mut original = lab.spawn(child::TEXT_TURN, crash.then_some(point));
        if crash {
            original.wait_reached(point);
            original.sigkill();
            let mut resumed = lab.spawn(child::RESUME_STOP_SETTLED, None);
            resumed.wait_note("stop-settled");
            resumed.sigkill();
        } else {
            original.wait_note("settled");
            original.sigkill();
        }
        let durable = lab.durable();
        assert_eq!(
            durable.count_events(|e| matches!(e, RuntimeEvent::ModelRequestStarted { .. })),
            1
        );
        assert_eq!(
            durable.count_events(|e| matches!(e, RuntimeEvent::AttemptCompleted { .. })),
            1
        );
        let messages = durable.canonical();
        let assistant = messages
            .iter()
            .find(|m| matches!(m, MessageBlock::Assistant(_)))
            .unwrap();
        let rows = durable
            .store()
            .read_hook_runs(&format!("{}:stop", assistant.id()))
            .unwrap();
        assert_eq!(rows.len(), 2);
        if crash {
            assert_eq!(rows[0].outcome, Some(HookOutcome::OutcomeUnknown));
        } else {
            assert!(matches!(
                rows[0].outcome,
                Some(HookOutcome::HandlerFailed { .. })
            ));
        }
        assert_eq!(
            rows[1].disposition,
            Some(HookDisposition::SkippedAfterPriorFailure)
        );
        assert!(rows[1].outcome.is_none());
        assert!(!lab.workspace().join("forbidden-stop").exists());
    }
}

#[test]
fn mixed_hook_batch_crash_keeps_one_result_per_sibling_and_truthful_gate_receipts() {
    use rustx_types::hooks::{HookDecision, HookDisposition, HookOutcome};
    for applied in [false, true] {
        let lab = Lab::new();
        let hooks = lab.root().join(".test-host/rustx/.agents/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::write(hooks.join("veto-read.toml"),br#"phase = "pre_tool_use"
tool_id = "builtin:read"
deadline_seconds = 30
[handler]
type = "command"
argv = ["/bin/sh","-c","""cat >/dev/null; while ! test -f hook-sibling-start; do sleep 0.02; done; printf '%s' '{"version":1,"result":{"decision":"deny","reason":"denied A"}}'"""]
"#).unwrap();
        std::fs::write(hooks.join("observer.toml"),br#"phase = "post_tool_use"
deadline_seconds = 10
[handler]
type = "command"
argv = ["/bin/sh","-c","""cat >> post-starts; printf '%s' '{"version":1,"result":{"decision":"observe"}}'"""]
"#).unwrap();
        let point = if applied {
            "after:append_canonical_batch"
        } else {
            "after:hook_result_recorded"
        };
        if !applied {
            std::fs::write(lab.workspace().join("hook-hold"), "hold").unwrap();
        }
        let mut original = lab.spawn(child::HOOK_MIXED_BATCH, Some(point));
        original.wait_reached(point);
        original.sigkill();
        if !applied {
            std::fs::remove_file(lab.workspace().join("hook-hold")).unwrap();
            let mut repair = lab.spawn(child::RESUME_IDLE, Some("after:repair_tool_turns"));
            repair.wait_reached("after:repair_tool_turns");
            repair.sigkill();
        }
        let durable = lab.durable();
        durable.recover();
        let messages = durable.canonical();
        let assistant = messages
            .iter()
            .find(|m| matches!(m, MessageBlock::Assistant(_)))
            .unwrap();
        let results = messages
            .iter()
            .filter_map(|m| {
                if let MessageBlock::Tool(tool) = m {
                    Some(tool)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(
            results
                .iter()
                .map(|t| t.tool_call_id.as_str())
                .collect::<Vec<_>>(),
            ["gate-A", "sibling-B"]
        );
        assert_eq!(
            matches!(results[0].result.status, ToolExecutionStatus::Denied { .. }),
            applied
        );
        let pre = durable
            .store()
            .read_hook_runs(&format!("{}:pre", assistant.id()))
            .unwrap();
        assert_eq!(pre.len(), 1);
        assert!(matches!(
            &pre[0].outcome,
            Some(HookOutcome::Returned {
                reply: HookDecision::Deny { .. }
            })
        ));
        assert_eq!(
            pre[0].disposition,
            Some(if applied {
                HookDisposition::Denied
            } else {
                HookDisposition::DisplacedByRecoveryTerminal
            })
        );
        let post = durable
            .store()
            .read_hook_runs(&format!("{}:post", assistant.id()))
            .unwrap();
        assert_eq!(post.len(), usize::from(applied));
        if applied {
            assert_eq!(
                post[0].disposition,
                Some(HookDisposition::DisplacedByRecoveryTerminal)
            );
        }
        assert!(!lab.workspace().join("post-starts").exists());
    }
}

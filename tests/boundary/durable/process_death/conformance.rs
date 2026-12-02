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

use crate::durable::{TranscriptEntry, TranscriptItem};
use crate::events::types::RuntimeEvent;
use crate::message::types::{
    AgentStatusModuleId, AssistantContentBlock, InboundKind, MessageBlock, UserContentBlock,
};
use crate::model::UnresolvedOutputSettlement;
use crate::publication::PublicationAuditKind;
use crate::runtime::identity::PublicationStreamId;
use crate::runtime::recovery::{AttemptRecoveryClass, ResumeDisposition};
use crate::tools::types::ToolExecutionStatus;

use super::child;
use super::harness::{Durable, Lab};

// ---------------------------------------------------------------------------
// Shared assertions
// ---------------------------------------------------------------------------

/// Whether the durable authority holds the provider outcome P.
fn has_p(durable: &Durable) -> bool {
    durable.has_event(|event| matches!(event, RuntimeEvent::ModelRequestCompleted { .. }))
}

/// Whether the durable authority holds the canonical Assistant acceptance C.
fn has_c(durable: &Durable) -> bool {
    durable.has_event(|event| matches!(event, RuntimeEvent::AssistantMessageCommitted { .. }))
}

/// Whether any durable tool execution ever started.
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

/// The canonical model-visible message shapes, in order.
fn shapes(messages: &[MessageBlock]) -> Vec<&'static str> {
    messages
        .iter()
        .map(|message| match message {
            MessageBlock::User(user) => match user.kind {
                InboundKind::Context(_) => "context",
                InboundKind::Message | InboundKind::QueuedMessage => "user",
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

/// The publication audits the reopened transcript exposes, in order.
fn audit_kinds(entries: &[TranscriptEntry]) -> Vec<PublicationAuditKind> {
    entries
        .iter()
        .filter_map(|entry| match &entry.item {
            TranscriptItem::PublicationAudit { audit } => Some(audit.kind),
            _ => None,
        })
        .collect()
}

/// The rendered content of every publication audit in the reopened transcript.
fn audit_text(entries: &[TranscriptEntry]) -> String {
    entries
        .iter()
        .filter_map(|entry| match &entry.item {
            TranscriptItem::PublicationAudit { audit } => Some(format!("{:?}", audit.content)),
            _ => None,
        })
        .collect()
}

/// The whole canonical history of one lineage, rendered for identity search.
///
/// Deliberately a debug rendering of every block: what the cut rows need to
/// see is that a *source* identity survives as text anywhere in the copied
/// prefix — in a tool result payload, in an Agent Status footer, in a message
/// source — without caring which shape carried it.
fn canonical_text(messages: &[MessageBlock]) -> String {
    messages
        .iter()
        .map(|message| format!("{message:?}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The rendered text of every canonical Agent Status message, in canonical
/// order.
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

/// The number of canonical Agent Status messages carrying the Todo module.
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

/// The number of durable Todo suppression facts.
fn todo_emission_count(durable: &Durable) -> usize {
    durable.count_events(|event| {
        matches!(
            event,
            RuntimeEvent::ContextContributionEmitted { emission, .. }
                if emission.key == crate::context::status::TODO_STATUS_EMISSION_KEY
        )
    })
}

/// The number of durable model-request start facts.
fn model_request_start_count(durable: &Durable) -> usize {
    durable.count_events(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. }))
}

/// The canonical tool results, by call id.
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

// ---------------------------------------------------------------------------
// Issue #130 — process-local PostToolBatch and durable Todo suppression
// ---------------------------------------------------------------------------

/// A settled tool batch leaves its `PostToolBatch` marker only in the dying
/// attempt. Because the durable tool-start fact proves that external work
/// happened, rustX intentionally terminalizes that attempt on recovery rather
/// than replaying a post-tool continuation. The reopened runtime receives no
/// inherited marker and recovery itself cannot create a model step from it.
#[test]
fn post_tool_batch_marker_is_not_recovered_after_external_side_effect_blocks_continuation() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::TODO_STATUS_TURN,
        Some("after:post_tool_batch_marker"),
    );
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

    // This crash is before the attempt's next model step. The settled
    // ToolResult does not erase the earlier ToolExecutionStarted evidence, so
    // recovery classifies the dead attempt as an external-outcome-known
    // attempt and terminalizes it. This is the external-side-effect recovery
    // contract: no post-tool continuation is replayed, and the process-local
    // marker is not reconstructed as a way around that decision.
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

/// A Todo reminder committed with model-turn start remains the suppression
/// authority after a real process death and reopen. A later `FreshInbound`
/// opportunity evaluates normally but suppresses the identical semantic
/// reminder through the bounded latest-emission head.
#[test]
fn committed_todo_suppression_survives_process_death() {
    let lab = Lab::new();
    let mut process = lab.spawn_nth(
        child::TODO_STATUS_TURN,
        Some("after:commit_model_turn_start"),
        2,
    );
    process.wait_reached("after:commit_model_turn_start");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(todo_status_count(&durable), 1);
    assert_eq!(todo_emission_count(&durable), 1);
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
    assert_eq!(todo_status_count(&durable), 1);
    assert_eq!(todo_emission_count(&durable), 1);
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

/// A prepared Todo candidate that loses before the model-turn-start commit
/// leaves neither canonical status nor durable suppression. After recovery
/// settles the dead continuation, a normal `FreshInbound` opportunity may emit
/// the same reminder exactly once.
#[test]
fn uncommitted_todo_emission_does_not_survive_process_death() {
    let lab = Lab::new();
    let mut process = lab.spawn_nth(
        child::TODO_STATUS_TURN,
        Some("before:commit_model_turn_start"),
        2,
    );
    process.wait_reached("before:commit_model_turn_start");
    process.sigkill();

    let durable = lab.durable();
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

    // Recovery intentionally creates no replacement continuation for this
    // externally-started dead attempt. This idle process proves that recovery
    // has no PostToolBatch marker or other work to consume before the
    // independent FreshInbound case below.
    let mut recovered = lab.spawn(child::RESUME_IDLE, None);
    recovered.wait_note("idle");
    recovered.sigkill();

    let mut resumed = lab.spawn(child::COLD_RESUME, None);
    resumed.resume_until("settled");
    resumed.sigkill();

    let durable = lab.durable();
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
        "the later committed FreshInbound reminder establishes suppression"
    );
}

/// The exact rendered System authority of one persisted request.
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

// ---------------------------------------------------------------------------
// 1. Canonical history atomicity
// ---------------------------------------------------------------------------

/// Death inside the inbound acceptance transaction leaves no half-accepted
/// message: nothing is pending, nothing is canonical, and the conversation
/// reopens with no work at all.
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
        super::harness::write_runtime_config_with_goal(lab.root());
        let mut process = lab.spawn(child::GOAL_ROUND, Some(gate));
        process.wait_reached(gate);
        process.sigkill();
        // Repeated recovery observes the same accepted ordinary work, never a Goal replay.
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

/// Once the acceptance transaction committed, the message is durably pending
/// and nothing else: acceptance is not adoption.
#[test]
fn accepted_inbound_survives_as_pending_only() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::TEXT_TURN, Some("after:accept_inbound"));
    process.wait_reached("after:accept_inbound");
    assert_eq!(&std::fs::read(lab.database()).unwrap()[18..20], &[2, 2]);
    assert!(
        lab.database()
            .with_file_name("conversation.sqlite-wal")
            .metadata()
            .unwrap()
            .len()
            > 32,
        "the killed writer must have real WAL frames"
    );
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(
        durable.store().load_pending().expect("pending").len(),
        1,
        "the accepted message is durably pending"
    );
    assert!(durable.canonical().is_empty(), "nothing became canonical");
    let report = durable.recover();
    assert_eq!(report.attempt_class(), &AttemptRecoveryClass::NotStarted);
    assert_eq!(report.pending_inbound(), 1);
    assert_eq!(report.resume(), ResumeDisposition::PendingInboundOnly);
}

/// Accepted inbound that a process never activated to adopt stays exactly one
/// pending item, whatever happens to that process.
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

/// Death inside the adoption transaction never produces half a canonical
/// adoption: the message is still pending and the Surface is untouched.
#[test]
fn pending_adoption_is_atomic() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::TEXT_TURN, Some("before:adopt_pending_batch"));
    process.wait_reached("before:adopt_pending_batch");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(durable.store().load_pending().expect("pending").len(), 1);
    assert_eq!(
        durable.canonical(),
        [] as [crate::message::types::MessageBlock; 0]
    );
    assert_eq!(durable.recover().pending_inbound(), 1);
}

/// After adoption commits, the message is canonical and no longer pending —
/// never both, never neither.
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
    // Adoption commits before the attempt publishes its start fact, so this
    // window leaves an adopted turn with no attempt evidence at all. Nothing
    // external can have happened, so the canonical turn continues through one
    // new attempt instead of being stranded.
    assert_eq!(report.attempt_class(), &AttemptRecoveryClass::NotStarted);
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
        assert_eq!(shapes(&durable.canonical()), vec!["user"]);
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
            ResumeDisposition::ContinueAdoptedTurn { goal: None }
        );
        let repeated = durable.recover();
        assert_eq!(
            repeated.resume(),
            ResumeDisposition::ContinueAdoptedTurn { goal: None }
        );
        assert!(repeated.reconciliation().is_empty());
        assert_eq!(
            durable.count_events(|event| matches!(event, RuntimeEvent::InboundTurnAdopted { .. })),
            1
        );
        assert_eq!(shapes(&durable.canonical()), vec!["user"]);
    }
}

/// The same window one turn later, in an ordinary multi-turn conversation.
///
/// Nothing about the canonical Surface distinguishes this trailing human
/// message from the first turn's already-answered one, and the Event Journal
/// now holds a complete settled attempt, so canonical shape plus "did any
/// attempt ever exist" cannot tell the two apart. Only the durable answer
/// obligation the adoption transaction committed can.
#[test]
fn a_turn_adopted_after_a_settled_attempt_continues() {
    let lab = Lab::new();
    // The second occurrence of the boundary is the second turn's adoption.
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
    // Every attempt in durable authority is terminal: the class carries no
    // information about the unanswered turn at all.
    assert_eq!(
        report.attempt_class(),
        &AttemptRecoveryClass::AlreadyTerminal
    );
    assert_eq!(
        report.resume(),
        ResumeDisposition::ContinueAdoptedTurn { goal: None },
        "the turn adopted after the settled attempt is still owed an answer"
    );
}

/// A turn drained into a **live** attempt at a safe boundary, killed before
/// the model request that would carry it.
///
/// The attempt is still durably non-terminal and its request plane reports the
/// *previous* request's known outcome, so the attempt classification alone
/// answers "an external outcome is known, nothing to continue". The obligation
/// the drain's adoption transaction committed is what keeps the newly adopted
/// message answerable.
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

/// The obligation must survive the recovery terminal that recovery itself
/// writes — otherwise recovery destroys its own permission.
///
/// This is the only row where the *reconciliation* is part of the boundary.
/// Recovery classifies the interrupted attempt, reports `ContinueAdoptedTurn`,
/// and in the same pass durably terminalizes the dead attempt with
/// `RestartInterrupted`. That terminal commits **before** the continuation it
/// permitted can reach a `ModelRequestStarted`, so a process that dies in the
/// new attempt-start window reopens onto a journal holding an adopted
/// canonical turn, a terminal attempt, and — if a recovery terminal counted as
/// a decision about the turn — no obligation. Nothing is pending, so nothing
/// would ever re-admit the message: it would be accepted, canonical, and
/// permanently unanswered.
///
/// A `RestartInterrupted` terminal is a statement about a dead attempt, not a
/// decision about the turn, so the obligation transfers to the attempt that
/// continues it. The chain is proven, not argued: kill, recover, reopen, kill
/// again in the same window, recover again.
#[test]
fn an_adopted_turn_survives_the_recovery_terminal_of_a_second_death() {
    let lab = Lab::new();
    // Occurrence 2 is the second turn's own attempt start: adopted, admitted,
    // and provably before any external start commit.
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

    // Recovery #1 permits the continuation and terminalizes the dead attempt
    // in the same pass.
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

    // Reopening that same durable authority must reach the same verdict.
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

    // The real second death: a reopened process that submits nothing, so the
    // attempt it starts is the recovered continuation and nothing else. It
    // dies in exactly the same window.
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

    // Nothing was re-adopted, duplicated, or sent along the way.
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

/// The obligation is consumed by the request start that carries the turn to
/// the provider, so an answered conversation is never re-answered on reopen.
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

/// Death immediately before the canonical Assistant transaction leaves no
/// Assistant message at all; death immediately after leaves exactly one.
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

/// The canonical `ToolResult` batch is one transaction: before it, the tool
/// turn has no result at all; after it, the result is canonical.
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

/// The detached background terminal enters the conversation lineage through
/// one durable transaction: before it, no terminal message exists, and
/// recovery — not the dead process — publishes it exactly once.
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

// ---------------------------------------------------------------------------
// 2. Provider / publication / conversation separation
// ---------------------------------------------------------------------------

/// Frames released before the provider outcome do not make the provider
/// outcome durable: killed before P, the stream is Incomplete.
#[test]
fn kill_before_p_with_released_frames_is_incomplete() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::TEXT_TURN, Some("during:model_settlement_provider"));
    process.wait_reached("during:model_settlement_provider");
    process.sigkill();

    let durable = lab.durable();
    assert!(!has_p(&durable), "P never committed");
    assert!(!has_c(&durable), "C never committed");
    let streams = durable.unsettled_publications();
    assert_eq!(streams.len(), 1, "one stream is open with staged frames");
    assert!(
        !streams[0].reached_publication_terminal(),
        "U never committed"
    );
    assert_publication_implication(&durable);

    let report = durable.recover();
    assert_eq!(report.publication_classes().len(), 1);
    assert_eq!(
        report.publication_classes()[0].kind,
        PublicationAuditKind::Incomplete
    );
    assert_eq!(
        audit_kinds(&durable.transcript()),
        vec![PublicationAuditKind::Incomplete]
    );
    assert!(!has_c(&durable), "recovery never fabricates the Assistant");
}

/// A structural `assembler.finish()` rejection after frames were released is
/// Incomplete and produces no provider outcome at all.
#[test]
fn structural_finish_failure_is_incomplete_without_p() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::STRUCTURAL_FAILURE,
        Some("before:terminalize_publication_audit"),
    );
    process.wait_reached("before:terminalize_publication_audit");
    process.sigkill();

    let durable = lab.durable();
    assert!(!has_p(&durable), "the structural rejection precedes P");
    let streams = durable.unsettled_publications();
    assert_eq!(streams.len(), 1);
    assert!(!streams[0].reached_publication_terminal());
    assert_publication_implication(&durable);

    let report = durable.recover();
    assert_eq!(
        report.publication_classes()[0].kind,
        PublicationAuditKind::Incomplete
    );
    assert!(
        !has_tool_start(&durable),
        "an incomplete proposal never became an execution"
    );
}

/// P committed and U not: the provider finished, but rustX never committed the
/// output for release, so the stream is Incomplete — Incomplete is defined on
/// the publication boundary, never the provider boundary.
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
    assert_eq!(
        report.publication_classes()[0].kind,
        PublicationAuditKind::Incomplete
    );
    assert!(
        matches!(
            report.attempt_class(),
            AttemptRecoveryClass::ExternalOutcomeKnown { .. }
        ),
        "a durable provider outcome is known, never indeterminate: {:?}",
        report.attempt_class()
    );
}

/// U committed and C not: the released output was complete and was never
/// accepted as conversation history.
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
    assert_eq!(
        report.publication_classes()[0].kind,
        PublicationAuditKind::Unaccepted
    );
    assert_eq!(
        audit_kinds(&durable.transcript()),
        vec![PublicationAuditKind::Unaccepted]
    );
    assert!(
        !durable
            .canonical()
            .iter()
            .any(|message| matches!(message, MessageBlock::Assistant(_))),
        "an Unaccepted audit never becomes a canonical Assistant"
    );
}

/// A terminal-only turn commits provider outcome, frames, canonical acceptance
/// and the empty-inbox Attempt terminal together, before any final publication.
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

/// First-write admission is part of its payload transaction. Neither an
/// unfinished final settlement nor a killed initial live flush creates a
/// durable empty stream that recovery could turn into a phantom audit.
#[test]
fn first_publication_write_killed_before_commit_leaves_no_empty_audit() {
    for (scenario, gate) in [
        (child::TEXT_TURN, "before:stage_publication_frames"),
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
            assert_eq!(
                report.reconciliation().publication_audits,
                [] as [(
                    crate::runtime::identity::PublicationStreamId,
                    crate::publication::frame::PublicationAuditKind
                ); 0]
            );
            assert_eq!(
                audit_kinds(&durable.transcript()),
                [] as [crate::publication::frame::PublicationAuditKind; 0]
            );
            assert!(!has_c(&durable) && !has_tool_start(&durable));
            assert_publication_implication(&durable);
        }
    }
}

/// C committed: the Message Ledger is the authority, the stream settled
/// canonically, and no audit is created.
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
    assert!(
        audit_kinds(&durable.transcript()).is_empty(),
        "no audit item exists for accepted output"
    );
}

/// No boundary of the streaming pipeline can create a durable `U` without `P`
/// or a durable `C` without `U`.
#[test]
fn no_boundary_creates_u_without_p_or_c_without_u() {
    for gate in [
        "after:commit_model_turn_start",
        "after:stage_publication_frames",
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
        // Recovery is the second chance to violate the implication, so it is
        // re-checked after the audits terminalize.
        durable.recover();
        assert_publication_implication(&durable);
    }
}

// ---------------------------------------------------------------------------
// 3. Model-proposed tool calls never become execution through audit
// ---------------------------------------------------------------------------

/// A proposal whose atomic final settlement never committed settles as
/// Incomplete and never authorizes an execution — not before the crash, and
/// not through recovery.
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
    assert_eq!(
        report.publication_classes()[0].kind,
        PublicationAuditKind::Incomplete
    );
    assert!(
        !has_tool_start(&durable),
        "recovery never authorizes an audited proposal"
    );
    assert!(
        tool_results(&durable.canonical()).is_empty(),
        "an audited proposal has no canonical result slot to repair"
    );
}

/// A publication audit is never conversation history: it never enters the
/// Message Ledger. A terminally unresolved audit may be carried once, but only
/// as the separately typed request-only value frozen in the later snapshot.
#[test]
fn a_publication_audit_carryover_stays_request_only() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::REJECTED_TOOL_TURN,
        Some("after:commit_publication_terminal"),
    );
    process.wait_reached("after:commit_publication_terminal");
    process.sigkill();
    let durable = lab.durable();
    durable.recover();

    assert!(
        !audit_text(&durable.transcript()).is_empty(),
        "the rejected output audit body exists"
    );
    assert!(
        !durable
            .canonical()
            .iter()
            .any(|message| matches!(message, MessageBlock::Assistant(_))),
        "the audit is not canonical history"
    );
    let initial_snapshot = durable
        .request_snapshots()
        .into_iter()
        .next()
        .expect("initial request snapshot");
    let source = PublicationStreamId::for_request(
        &initial_snapshot.identity.attempt_id,
        &initial_snapshot.provisional_message_id,
    );
    assert_eq!(
        durable
            .store()
            .load_pending_unresolved_output_stream_id()
            .expect("pending carryover source"),
        Some(source.clone())
    );

    // A reopened runtime issues a new request. Its canonical context still
    // contains only Ledger identities, while the selected audit appears in a
    // distinct frozen request-only field.
    let mut resumed = lab.spawn(child::COLD_RESUME, None);
    resumed.resume_until("settled");
    resumed.sigkill();

    let durable = lab.durable();
    let canonical_ids: Vec<String> = durable
        .canonical()
        .iter()
        .map(|message| crate::conversation::message_id_of(message).to_string())
        .collect();
    for snapshot in durable.request_snapshots() {
        for id in &snapshot.request_context_ids {
            assert!(
                canonical_ids.contains(&id.to_string()),
                "request context {id} is not a canonical message"
            );
        }
    }
    let snapshots = durable.request_snapshots();
    let resumed_snapshot = snapshots.get(1).expect("resumed request snapshot");
    assert_eq!(
        resumed_snapshot.unresolved_output_carryover_source,
        Some(source.clone())
    );
    assert_eq!(
        resumed_snapshot
            .unresolved_output_carryover
            .as_ref()
            .map(|carryover| carryover.source_stream_id.clone()),
        Some(source)
    );
    assert_eq!(
        resumed_snapshot
            .unresolved_output_carryover
            .as_ref()
            .map(|carryover| carryover.source_settlement),
        Some(UnresolvedOutputSettlement::Unaccepted)
    );
    assert!(
        resumed_snapshot
            .request_context_ids
            .iter()
            .all(|id| *id != initial_snapshot.provisional_message_id),
        "carryover has no canonical MessageId in the frozen context"
    );
    assert!(
        audit_kinds(&durable.transcript()).contains(&PublicationAuditKind::Unaccepted),
        "the audit remains publication evidence after reopen"
    );
}

/// Publication evidence may commit before the attempt terminal transition,
/// but the attempt terminal and pending carryover pointer are one semantic
/// transaction. Two real process deaths prove the recovery prefix:
/// recovery #1 can settle the audit and die before the terminal transaction;
/// recovery #2 derives the same request identity, selects the same audit, and
/// commits both facts together. The later primary start consumes that one
/// pointer exactly once.
#[test]
fn unresolved_output_carryover_recovery_reuses_the_same_audit_across_second_crash() {
    let lab = Lab::new();
    let mut first = lab.spawn(
        child::UNRESOLVED_CARRYOVER,
        Some("before:commit_attempt_terminal"),
    );
    first.wait_reached("before:commit_attempt_terminal");
    first.sigkill();

    let durable = lab.durable();
    let snapshots = durable.request_snapshots();
    let snapshot = snapshots.first().expect("the unresolved request snapshot");
    let source = PublicationStreamId::for_request(
        &snapshot.identity.attempt_id,
        &snapshot.provisional_message_id,
    );
    assert_eq!(
        durable
            .store()
            .load_pending_unresolved_output_stream_id()
            .expect("pending source before terminal commit"),
        None,
        "a rolled-back producer transition exposes no pointer"
    );
    assert_eq!(
        durable
            .store()
            .load_publication_audit(&source)
            .expect("publication audit lookup")
            .expect("publication evidence committed before the producer tx")
            .kind,
        PublicationAuditKind::Incomplete
    );
    assert!(!durable.has_event(|event| matches!(event, RuntimeEvent::AttemptFailed { .. })));

    // Startup recovery #1 reaches the same semantic producer transaction and
    // is killed while it is open. Nothing from that transaction is visible.
    let mut second = lab.spawn(child::COLD_RESUME, Some("before:commit_attempt_terminal"));
    second.wait_reached("before:commit_attempt_terminal");
    second.sigkill();
    let durable = lab.durable();
    assert!(!durable.has_event(|event| matches!(event, RuntimeEvent::AttemptFailed { .. })));
    assert_eq!(
        durable
            .store()
            .load_pending_unresolved_output_stream_id()
            .expect("pending source after recovery #1 crash"),
        None
    );

    // Startup recovery #2 uses the same durable last-started request and the
    // same descending keyed selector. Its successful terminal commit installs
    // the source; the ordinary request that follows consumes it at model start.
    let mut third = lab.spawn(child::COLD_RESUME, None);
    third.resume_until("settled");
    third.sigkill();
    let durable = lab.durable();
    assert_eq!(
        durable
            .store()
            .load_pending_unresolved_output_stream_id()
            .expect("successful primary start consumes carryover"),
        None
    );
    assert_eq!(
        durable.count_events(|event| matches!(event, RuntimeEvent::AttemptFailed { .. })),
        1,
        "the interrupted attempt has exactly one recovery terminal"
    );
    let snapshots = durable.request_snapshots();
    let consumer_snapshot = snapshots
        .get(1)
        .expect("the resumed primary request snapshot");
    assert_eq!(
        consumer_snapshot.unresolved_output_carryover_source,
        Some(source),
        "the resumed request froze the selected source before consuming it"
    );
}

/// Internal retry generations are not unresolved logical steps. If the final
/// retry atomically commits canonical acceptance and its terminal, process
/// death before publication must not resurrect an earlier partial audit
/// as carryover.
#[test]
fn recovery_of_internal_retry_success_does_not_install_old_carryover() {
    let lab = Lab::new();
    let mut process = lab.spawn(
        child::INTERNAL_RETRY_SUCCESS,
        Some("after:settle_model_turn"),
    );
    process.wait_reached("after:settle_model_turn");
    process.sigkill();

    let durable = lab.durable();
    assert_eq!(
        durable.count_events(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. })),
        3,
        "the two partial generations and final success all started"
    );
    assert_eq!(
        durable
            .count_events(|event| matches!(event, RuntimeEvent::AssistantMessageCommitted { .. })),
        1,
        "only the final retry reached canonical acceptance"
    );
    assert!(
        durable
            .transcript()
            .iter()
            .filter_map(|entry| match &entry.item {
                TranscriptItem::PublicationAudit { audit } => Some(audit),
                _ => None,
            })
            .count()
            >= 2,
        "the earlier retry generations remain publication evidence"
    );
    assert_eq!(
        durable
            .store()
            .load_pending_unresolved_output_stream_id()
            .expect("pending carryover source before recovery"),
        None,
        "the accepted final settlement did not install old carryover"
    );

    // Recovery sees the accepted final retry and terminal in one commit.
    // It must not choose an older audit for this canonical logical step.
    let report = durable.recover();
    assert_eq!(
        report.attempt_class(),
        &AttemptRecoveryClass::AlreadyTerminal
    );
    assert_eq!(
        durable
            .store()
            .load_pending_unresolved_output_stream_id()
            .expect("pending carryover source after recovery"),
        None
    );
    assert_eq!(
        durable.count_events(|event| matches!(event, RuntimeEvent::AttemptFailed { .. })),
        0,
        "recovery cannot fabricate failure after atomic final completion"
    );

    // A later primary request remains ordinary canonical input: no old retry
    // audit is admitted as request-only context.
    let mut resumed = lab.spawn(child::COLD_RESUME, None);
    resumed.resume_until("settled");
    resumed.sigkill();
    let snapshots = lab.durable().request_snapshots();
    assert!(
        snapshots
            .last()
            .is_some_and(|snapshot| snapshot.unresolved_output_carryover_source.is_none()),
        "the later primary request has no retry-audit carryover"
    );
}

// ---------------------------------------------------------------------------
// 4. Tool external-outcome recovery
// ---------------------------------------------------------------------------

/// Killed before the execution start commit, no external side effect was ever
/// authorized: the canonical result slot settles as cancelled, not as an
/// unknown outcome and never by re-running the tool.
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
    assert_eq!(
        report.reconciliation().repaired_tool_results.len(),
        1,
        "the structurally missing result slot is repaired"
    );
    let results = tool_results(&durable.canonical());
    assert_eq!(results.len(), 1);
    assert!(
        matches!(results[0].1, ToolExecutionStatus::Cancelled { .. }),
        "an unstarted call settles as cancelled: {results:?}"
    );
    assert!(
        !has_tool_start(&durable),
        "recovery never starts the execution"
    );
}

/// Killed after the execution start commit, the external outcome is unknown
/// and stays unknown: continuation is blocked, the repaired result is
/// `OutcomeUnknown`, and nothing is inferred from workspace state.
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

/// A durably known tool outcome that never reached its canonical settlement is
/// preserved exactly, and the attempt is never described as "nothing started".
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
    assert_eq!(
        tool_results(&durable.canonical()),
        [] as [(
            std::string::String,
            crate::tools::types::ToolExecutionStatus
        ); 0]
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
        "the exact durable outcome is repaired into the canonical slot"
    );
    assert_eq!(
        durable.count_events(|event| matches!(event, RuntimeEvent::ToolExecutionStarted { .. })),
        1,
        "recovery never re-executes the tool"
    );
}

// ---------------------------------------------------------------------------
// 5. Interaction ordering
// ---------------------------------------------------------------------------

/// A process that dies holding a pending waiter leaves only the requested
/// audit: no settlement, no execution, and no recreated waiter after reopen.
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

    // Reopening recreates no waiter and auto-executes nothing.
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

/// An approval that settled before the crash is historical audit evidence
/// only: it never authorizes an execution in the reopened runtime, and the
/// durable order `requested < settled < started` holds.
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

// ---------------------------------------------------------------------------
// 6. Compaction
// ---------------------------------------------------------------------------

/// Killed while the compaction summary side request is in flight, nothing of
/// the compaction is durable and the old Surface remains authoritative.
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

/// The shipped executor confirms starts before granting/entering the adapter.
/// Death preserves unresolved historical facts; cold native recovery dispatches nothing.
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

/// Killed inside the Surface Replace transaction, the compaction is entirely
/// absent; killed just after it, checkpoint content, activation, receipt and
/// local completion are present together, while canonical history is intact.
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
        &head.candidate.items[0].message,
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
}

/// Compaction is not a configuration publication boundary: the request issued after a
/// committed compaction still carries the generation the runtime loaded, even
/// though the project instructions and the Skill catalog changed on disk in
/// between.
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
    let first = system_prompt(&durable, 0);
    let last = system_prompt(&durable, snapshots.len() - 1);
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

// ---------------------------------------------------------------------------
// 7. Context / System / resource / lineage authority
// ---------------------------------------------------------------------------

/// Editing every resource under a live runtime changes nothing about the
/// generation that runtime already loaded — while an already-discovered
/// Skill's *body* stays ordinary file content a later native Read observes.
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

    // Pi-style progressive disclosure: the catalog is frozen at R1, but the
    // Skill body a native Read returns is the current file.
    assert!(
        format!("{:?}", durable.canonical()).contains("R2 alpha body"),
        "a later native Read observes the current SKILL.md body"
    );
}

/// Cold resume after external edits: the reopened runtime loads current
/// resources once for its first new request, while every historical fact — the
/// Ledger, the transcript, and the old `RequestSnapshot` — keeps its exact old
/// value.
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
    assert!(fresh.contains("R2 alpha summary"));

    // The old snapshot still reconstructs its exact old authority without
    // reading current disk.
    assert_eq!(
        snapshots[0].effective_system_prompt,
        historical_snapshot.effective_system_prompt
    );
    assert_eq!(
        snapshots[0].tool_definitions,
        historical_snapshot.tool_definitions
    );

    // Historical conversation state is unchanged; only new turns are appended.
    let ledger = durable.canonical();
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
    // The Skill body entered history through a real native Read, by value.
    assert!(
        format!("{ledger:?}").contains("R2 alpha body"),
        "the new Read observed the current body"
    );
}

/// A native Read of a deleted, already-discovered Skill returns the normal read
/// error, and the historical `ToolResult` that captured the old body keeps its
/// exact old value.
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

/// Invalid current resources fail runtime creation explicitly instead of
/// falling back to the historical generation as live authority.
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

/// A process that died before its first model request leaves no durable
/// resource or Skill-guidance record at all; reopening simply loads current
/// resources for the future request.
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

/// The `/fork` cut, proven across a real process death.
///
/// A cut is not a copy. The new lineage is seeded through `initialize` with
/// the exact canonical prefix *before* the selected human message, and
/// `initialize` is not an adoption: it commits no answer obligation, no
/// attempt, and none of the source's durable ownership. So the one thing a
/// naive implementation would get wrong — inheriting the source's live work
/// along with its words — is exactly what this row forbids.
///
/// The source lineage owns a detached background execution and a subagent
/// child when the cut is taken, and both are on the far side of the boundary.
#[test]
fn a_forked_lineage_cuts_the_history_and_inherits_no_durable_ownership() {
    assert_cut_lineage(child::SESSION_FORK);
}

/// The `/branch` cut of the same rule.
///
/// `/branch` publishes a new **node inside the active Session** rather than a
/// new Session, and it is a different catalog transaction with a different
/// parent linkage. It shares only `prepare`'s seed computation, so proving one
/// does not prove the other: a cut that inherited ownership through the node
/// path would be invisible to the fork row.
#[test]
fn a_branched_lineage_cuts_the_history_and_inherits_no_durable_ownership() {
    assert_cut_lineage(child::SESSION_BRANCH);
}

/// The shared body of the two cut rows.
///
/// Both operations must leave exactly the same durable world: the source
/// lineage untouched and still solely responsible for its own ownership, and
/// a new lineage holding the cut prefix by value and owning nothing at all.
fn assert_cut_lineage(scenario: &str) {
    let lab = Lab::new();
    let mut process = lab.spawn(scenario, None);
    let cut = process.wait_note_prefixed("cut:");
    assert_eq!(cut, "cut:ok", "the cut published: {cut}");
    process.sigkill();

    // The catalog is the durable authority for *which* lineage is active. The
    // cut made the new one active, and the source keeps its own identity.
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

    // ---- The source lineage is untouched by the cut. ----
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

    // ---- The cut lineage holds the prefix, ownership words included. ----
    assert_eq!(
        shapes(&cut_lineage.canonical()),
        vec![
            "user",
            "context",
            "context",
            "assistant-call",
            "tool",
            "assistant",
            "user",
            "context",
            "assistant-call",
            "tool",
            "assistant",
            "user",
            "user",
            "assistant",
        ],
        "the seed is the exact prefix before the selected human message"
    );

    // This is what makes the row non-vacuous: the copied prefix genuinely
    // carries the source's live ownership *identities*, as canonical text.
    let copied = canonical_text(&cut_lineage.canonical());
    let execution = source
        .journal()
        .iter()
        .find_map(|entry| match &entry.event {
            RuntimeEvent::BackgroundExecutionCommitted { execution_id, .. } => {
                Some(execution_id.to_string())
            }
            _ => None,
        })
        .expect("source owns an execution");
    assert!(copied.contains(&execution));
    assert!(copied.contains(&format!("job {execution} | bash | running")));
    let children = owned_subagents(&source);
    assert!(copied.contains(&children[0]));
    let agent = source
        .journal()
        .into_iter()
        .find_map(|entry| match entry.event {
            RuntimeEvent::SubagentOwnershipCommitted { child_agent_id, .. } => Some(child_agent_id),
            _ => None,
        })
        .expect("source owns a durable Agent");
    assert!(copied.contains(agent.as_str()));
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
                value.get("output_path")?.as_str().map(str::to_owned)
            })
        })
        .expect("the source Accepted result owns its literal output locator");
    assert!(copied.contains(&output_path));
    let output_path = std::path::Path::new(&output_path);
    assert!(crate::tools::native::bash_operation_at(output_path).is_some());
    assert!(
        !output_path.exists(),
        "the locator never names a Server file"
    );

    // …and every one of those identities is inert. The destination Journal is
    // empty, so nothing was resolved, adopted, reattached, relaunched, or
    // cancelled on the strength of what the text says.
    assert!(
        cut_lineage.journal().is_empty(),
        "a seeded lineage inherits no durable runtime fact at all: {:?}",
        cut_lineage
            .journal()
            .iter()
            .map(|envelope| &envelope.event)
            .collect::<Vec<_>>()
    );

    // ---- The cut lineage owes nothing and owns nothing. ----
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

    // The source's own ownership settles in the source lineage and nowhere
    // else — whether the cut's quiescence published the terminal or the
    // source's own recovery did, it happens once, there.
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

/// The branch-node publication is a **separate** catalog transaction with its
/// own parent linkage and its own active-selection rule, so its atomicity does
/// not follow from the Session one.
#[test]
fn death_before_the_branch_visibility_commit_keeps_the_source_active() {
    assert_publication_is_atomic(child::SESSION_BRANCH, "before:publish_node", false);
}

#[test]
fn death_after_the_branch_visibility_commit_publishes_the_whole_lineage() {
    assert_publication_is_atomic(child::SESSION_BRANCH, "after:publish_node", true);
}

/// The shared body of the four publication-boundary rows.
///
/// `committed` is the durable world the boundary is on the far side of.
/// `destination` is the `(Session, conversation)` the operation seeds: `/fork`
/// creates a new Session, `/branch` adds a node under the active one, and the
/// two allocate their identities from different domains.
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

    // The destination database exists on **both** sides of the boundary:
    // `prepare_*` seeds it before the catalog transaction opens. What the
    // visibility commit decides is only whether the catalog names it.
    let seeded = lab.lineage(&destination_session, &destination_conversation);
    assert_eq!(
        shapes(&seeded.canonical()),
        vec![
            "user",
            "context",
            "context",
            "assistant-call",
            "tool",
            "assistant",
            "user",
            "context",
            "assistant-call",
            "tool",
            "assistant",
            "user",
            "user",
            "assistant",
        ],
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
        // The seed is a complete conversation that nothing points at: an inert
        // orphan, not a half-published lineage. The reopened world is exactly
        // the pre-cut world.
        assert!(
            !lab.catalog_names(&destination_conversation),
            "an uncommitted destination is named by no Session and no node"
        );
    }

    // The source lineage is intact and independently recoverable either way.
    // The publication boundary is not a conversation-store boundary, and it
    // never leaves the source half-written.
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

/// The identity half of the cut: the historical identities the destination
/// *copied* are text, and are never resolved into anything live.
///
/// This is the row the seed makes dangerous rather than safe. The destination
/// context genuinely contains `exec_1`, `conversation-1-subagent-1`,
/// `agent-conversation-1-subagent-1`, the source's private tool-output path,
/// and three Agent Status footers reading `job exec_1 | bash | running` — all
/// copied verbatim from a lineage whose execution is still owned elsewhere. A
/// runtime that resolved ownership from history would find every one of them.
///
/// So the resumed lineage answers a turn that starts **nothing**, and the
/// proof is what it does not do: no registry ownership, no resolve, no
/// reattach, no relaunch, and no cancellation of a child it never owned. Its
/// own newly composed Agent Status carries no background section at all, and
/// its conversation-scoped domains start from its own ordinal zero.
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

    // The copied prefix really does name the source's live work.
    let (active_session, active_node) = lab.session_node(&lab.catalog().persisted_session_ids()[1]);
    let seeded = lab.lineage(&active_session, &active_node.conversation_id);
    let copied = canonical_text(&seeded.canonical());
    let owned = source
        .journal()
        .iter()
        .filter_map(|entry| match &entry.event {
            RuntimeEvent::BackgroundExecutionCommitted { execution_id, .. } => {
                Some(execution_id.to_string())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let agent = format!("agent-{}", source_subagents[0]);
    for identity in [
        owned[0].as_str(),
        source_subagents[0].as_str(),
        agent.as_str(),
    ] {
        assert!(
            copied.contains(identity),
            "the destination context copied {identity}, which is the point of this row"
        );
    }

    // Now let that lineage run a turn of its own.
    let mut resumed = lab.spawn(child::SESSION_RESUME, None);
    assert_eq!(
        resumed.wait_note_prefixed("recovery:"),
        "recovery:PendingInboundOnly",
        "the reopened cut lineage starts nothing on its own"
    );
    resumed.wait_note("settled");
    resumed.sigkill();

    let cut_lineage = lab.lineage(&active_session, &active_node.conversation_id);

    // Nothing in the copied history became live state. Every one of these is a
    // distinct way a runtime could have resurrected the source's work.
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

    // The Agent Status the cut lineage composed for its own turn is the
    // sharpest evidence: the same renderer that filled three copied footers
    // with `exec_1` produces no background section here, because the registry
    // — not the history — is the ownership authority.
    let statuses = status_texts(&cut_lineage.canonical());
    assert_eq!(
        statuses.len(),
        2,
        "the resumed turn emits no new status when neither module has useful content"
    );
    assert!(
        statuses.iter().any(|status| status.contains(&owned[0])),
        "…while the copied historical statuses still name it, by value"
    );

    // Identity domains: every copied `MessageId` was reissued, and the
    // lineage's own attempt domain starts at its own ordinal zero.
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

    // And the source is untouched by everything the cut lineage did.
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

/// The durably owned subagent identities of one lineage.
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

/// The canonical message identities of one lineage.
fn message_ids(messages: &[MessageBlock]) -> Vec<String> {
    messages
        .iter()
        .map(|message| crate::conversation::message_id_of(message).to_string())
        .collect()
}

// ---------------------------------------------------------------------------
// 7b. Display projection publication (Issue #386)
// ---------------------------------------------------------------------------

// P10 (a): the canonical first boundary is committed, but the child is frozen
// inside the adoption transition — still holding the store connection mutex —
// so the one-shot publisher cannot have observed the commit. The projection
// is provably absent, the adopted turn recovers exactly like the plain
// `after:adopt_pending_batch` row, and the explicit repair seam derives and
// publishes exactly the first line.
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
    assert_eq!(report.attempt_class(), &AttemptRecoveryClass::NotStarted);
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
// durable. The publisher freeze pins only the catalog plane, so attempt-plane
// facts are deliberately not asserted here. Repair publishes the same line.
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
    // ParkUntilCancelled: no assistant block can exist, and the publisher only
    // runs after the user boundary committed.
    assert_eq!(shapes(&durable.canonical()), vec!["user"]);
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

// ---------------------------------------------------------------------------
// 8. Background / subagent recovery
// ---------------------------------------------------------------------------

/// Ownership committed and the child still running at process death: recovery
/// terminalizes the ownership exactly once, and repeating recovery changes
/// nothing.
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

    // Recovery is absorbing: a second restart adds no second terminal.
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

/// A reopened runtime never resurrects the dead process's background
/// execution: no new ownership is committed and no old owner is reattached.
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

/// Neither the historical Agent Status text nor the canonical history ever
/// revives background ownership across a process death.
///
/// The trap this row closes is specific. Agent Status is a **canonical
/// message**: the status admitted for the second turn was composed while a
/// real detached execution was live, so it literally says
/// `Background jobs: tool exec_1 | bash | …`, and it stays in the Ledger
/// forever. A reopened runtime reads that message back as ordinary history.
/// If ownership were ever reconstructed from what history *says* — instead of
/// from the durable ownership facts and the process-local registry — the
/// reopened conversation would believe it still owns a process that died with
/// its owner.
///
/// So the same rendered section is the evidence on both sides: the historical
/// status keeps it by value, and the status composed after the reopen must not
/// contain it at all.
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
            "context",
            "assistant",
        ],
        "the second turn contributes no new status while the prior one remains visible"
    );
    let before = status_texts(&durable.canonical());
    assert_eq!(before.len(), 2);
    assert!(
        !before[0].contains("Background jobs:"),
        "the first turn's status predates the execution: {}",
        before[0]
    );
    assert!(
        before[1].contains("Background jobs:"),
        "the second turn's status was composed while the execution was live: {}",
        before[1]
    );
    let execution_id = durable
        .journal()
        .into_iter()
        .find_map(|envelope| match envelope.event {
            RuntimeEvent::BackgroundExecutionCommitted { execution_id, .. } => Some(execution_id),
            _ => None,
        })
        .expect("one durably owned execution");
    assert!(
        before[1].contains(execution_id.as_str()),
        "the historical status names the owned execution {execution_id}: {}",
        before[1]
    );

    // Reopen and answer one more turn. The dead process's `sleep 300` went
    // with its process group; the reopened runtime owns nothing.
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
        &after[..2],
        &before[..],
        "the historical status messages are retained by value and never refreshed"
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

    // Recovery is absorbing: repeating it adds no second terminal, and the
    // published terminal count stays at exactly one.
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

/// Death immediately before the subagent terminal publication transaction.
///
/// The terminal candidate is durably known to the dead process only as
/// process-local driver state; the durable authority still holds an owned,
/// unpublished child. Recovery must publish exactly one terminal — never a
/// half-published lineage terminal, and never a second one.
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

/// A reopened runtime never reattaches or relaunches the dead process's child,
/// and never re-adopts its historical identity.
///
/// A v1 child is one-shot and process-local: there is no reattach by
/// construction, and the durable proof is that a live reopened runtime commits
/// no second ownership, starts no second child, and reseeds its ordinal
/// allocator above every identity already in durable authority.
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

// ---------------------------------------------------------------------------
// 9. Transcript recovery
// ---------------------------------------------------------------------------

/// After a real process death the derived transcript still pages canonical
/// history, the interaction audit, the publication audit, and history retired
/// from the current Surface by compaction.
#[test]
fn the_transcript_pages_every_durable_owner_after_process_death() {
    // Canonical Assistant and ToolResult history.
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

    // Incomplete and Unaccepted publication audits.
    for (gate, kind) in [
        (
            "after:event:model_request_completed",
            PublicationAuditKind::Incomplete,
        ),
        (
            "after:commit_publication_terminal",
            PublicationAuditKind::Unaccepted,
        ),
    ] {
        let lab = Lab::new();
        let mut process = lab.spawn(child::REJECTED_TOOL_TURN, Some(gate));
        process.wait_reached(gate);
        process.sigkill();
        let durable = lab.durable();
        durable.recover();
        assert_eq!(audit_kinds(&durable.transcript()), vec![kind]);
    }

    // The interaction audit.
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

    // History retired from the current Surface by compaction.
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

/// Client presence at crash time is not part of the durable contract: a child
/// with no observation bridge at all produces the same durable state as one
/// with a client-facing consumer attached.
#[test]
fn client_presence_at_crash_time_changes_no_durable_result() {
    let gate = "during:model_settlement_frames";

    let with_client = Lab::new();
    let mut process = with_client.spawn(child::TEXT_TURN, Some(gate));
    process.wait_reached(gate);
    process.sigkill();
    let durable = with_client.durable();
    durable.recover();
    let attached = (
        shapes(&durable.canonical()),
        audit_kinds(&durable.transcript()),
    );

    let without_client = Lab::new();
    let mut process = without_client.spawn(child::TEXT_TURN_NO_CLIENT, Some(gate));
    // The only rendezvous is the durable boundary itself. Waiting on the
    // child's own "submitted" note first would race the boundary the admission
    // worker reaches concurrently, and prove nothing extra: the child parks
    // owning its runtime, so reaching the boundary is what says the submit
    // travelled the whole real admission path.
    process.wait_reached(gate);
    process.sigkill();
    let durable = without_client.durable();
    durable.recover();
    let detached = (
        shapes(&durable.canonical()),
        audit_kinds(&durable.transcript()),
    );

    assert_eq!(attached, detached);
}

// ---------------------------------------------------------------------------
// Combination scenarios
// ---------------------------------------------------------------------------

/// A slow streaming model, a second inbound accepted while the stream is open,
/// and process death before the provider outcome: the two planes stay
/// independent and linearizable.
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
    assert_eq!(
        report.publication_classes()[0].kind,
        PublicationAuditKind::Incomplete
    );
    assert_eq!(report.pending_inbound(), 1, "the pending item is preserved");
    assert_eq!(
        report.resume(),
        ResumeDisposition::BlockedIndeterminate,
        "an indeterminate provider outcome blocks continuation, not acceptance"
    );
}

/// A background-capable turn killed before the canonical Assistant boundary:
/// the open stream settles as exactly one audit, and because no proposal was
/// ever accepted, no background ownership exists to reattach.
#[test]
fn background_capable_turn_and_streaming_publication_compose() {
    let lab = Lab::new();
    let mut process = lab.spawn(child::BACKGROUND_TOOL, Some("before:settle_model_turn"));
    process.wait_reached("before:settle_model_turn");
    process.sigkill();

    let durable = lab.durable();
    assert_publication_implication(&durable);
    let report = durable.recover();
    assert_eq!(
        report.publication_classes().len(),
        1,
        "the open stream settles as exactly one audit"
    );
    assert!(
        !has_tool_start(&durable),
        "no proposal became an execution before C"
    );
    assert!(
        report.background_classes().is_empty(),
        "no background ownership was ever committed before C"
    );
}

/// A tool that already produced its canonical result, a continuation request in
/// flight, and a second inbound accepted during it: process death leaves the
/// settled tool result canonical, the continuation indeterminate, and the new
/// inbound pending.
#[test]
fn settled_tool_result_and_new_inbound_compose_with_an_indeterminate_request() {
    let lab = Lab::new();
    // The second acceptance is the inbound that arrives while the continuation
    // request is in flight, so the child freezes with all three facts durable:
    // the settled tool result, the started continuation request, and the newly
    // accepted inbound.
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

/// An approval settlement, the tool-start boundary, and a real process death
/// compose exactly as their owners specify: the settlement precedes the
/// external side effect, the outcome stays unknown, and the audit stays one
/// historical fact.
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

/// Case B: the canonical adoption committed, but no request ever started.
/// This differs from the existing accepted-but-still-pending recovery case.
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
fn goal350_disabled_recovery_interrupt_stays_paused_after_reenable() {
    recovered_adopted_interrupt(child::GOAL_ROUND, child::GOAL_RECOVER_INTERRUPT, true);
}

fn recovered_adopted_interrupt(initial: &str, resumed: &str, disable_on_reopen: bool) {
    use crate::goal::GoalPhase;
    let lab = Lab::new();
    super::harness::write_runtime_config_with_goal(lab.root());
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
    if disable_on_reopen {
        // The ordinary configuration composes no Goal extension. Durable
        // history still proves that this already-adopted turn is Goal work.
        lab.write_runtime_config(false);
    }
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
    if disable_on_reopen {
        // The interrupted child already completed ordinary runtime shutdown.
        // Re-enable on the very same conversation: Paused must remain the
        // reason no new work is admitted, rather than disabled composition.
        drop(durable);
        super::harness::write_runtime_config_with_goal(lab.root());
        let mut process = lab.spawn(child::GOAL_REOPEN_PAUSED, None);
        process.wait_note("reenabled-paused-proved");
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

/// The same accepted call has three different hook receipts across these cuts.
/// Only native repair may produce the missing canonical tool result.
#[test]
fn hook_gate_crash_preserves_known_evidence_without_replaying_dispatch() {
    use rustx_types::hooks::{HookDecision, HookDisposition, HookOutcome};
    use std::io::Write as _;
    for (point, started, known) in [
        ("before:hook_dispatch_claim", false, false),
        ("after:hook_dispatch_claim", false, false),
        ("after:hook_result_recorded", true, true),
    ] {
        let lab = Lab::new();
        let mut config = std::fs::OpenOptions::new()
            .append(true)
            .open(lab.root().join("rustx.toml"))
            .unwrap();
        config.write_all(br#"
[[hooks]]
id = "veto"
phase = "pre_tool_use"
deadline_ms = 10000
[hooks.handler]
type = "command"
argv = ["/bin/sh", "-c", """cat >/dev/null && echo ran >> hook-starts && printf '%s' '{"version":1,"result":{"decision":"deny","reason":"test veto"}}'"""]
"#).unwrap();
        drop(config);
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
            "\n[phase_budget_ms]\nuser_prompt_submit = {}",
            if expired { 500 } else { 30000 }
        )
        .unwrap();
        document.write_all(br#"
[[hooks]]
id = "check-input"
phase = "user_prompt_submit"
deadline_ms = 10000
[hooks.handler]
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
    use std::io::Write as _;
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(lab.root().join("rustx.toml"))
        .unwrap();
    config.write_all(br#"
[[hooks]]
id = "extra-step"
phase = "stop"
deadline_ms = 10000
[hooks.handler]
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
    use std::io::Write as _;
    for crash in [false, true] {
        let lab = Lab::new();
        let mut config = std::fs::OpenOptions::new()
            .append(true)
            .open(lab.root().join("rustx.toml"))
            .unwrap();
        config.write_all(br#"
[[hooks]]
id = "fails"
phase = "stop"
deadline_ms = 10000
[hooks.handler]
type = "command"
argv = ["/bin/sh","-c","cat >/dev/null && exit 1"]
[[hooks]]
id = "extra-step"
phase = "stop"
deadline_ms = 10000
[hooks.handler]
type = "command"
argv = ["/bin/sh","-c","""cat >/dev/null && echo ran >> forbidden-stop && printf '%s' '{"version":1,"result":{"decision":"continue_once","reason":"verify"}}'"""]
"#).unwrap();
        drop(config);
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
    use std::io::Write as _;
    for applied in [false, true] {
        let lab = Lab::new();
        let mut config = std::fs::OpenOptions::new()
            .append(true)
            .open(lab.root().join("rustx.toml"))
            .unwrap();
        config.write_all(br#"
[[hooks]]
id = "veto-read"
phase = "pre_tool_use"
tool_id = "builtin:read"
deadline_ms = 30000
[hooks.handler]
type = "command"
argv = ["/bin/sh","-c","""cat >/dev/null; while ! test -f hook-sibling-start; do sleep 0.02; done; printf '%s' '{"version":1,"result":{"decision":"deny","reason":"denied A"}}'"""]
[[hooks]]
id = "observer"
phase = "post_tool_use"
deadline_ms = 10000
[hooks.handler]
type = "command"
argv = ["/bin/sh","-c","""cat >> post-starts; printf '%s' '{"version":1,"result":{"decision":"observe"}}'"""]
"#).unwrap();
        drop(config);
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

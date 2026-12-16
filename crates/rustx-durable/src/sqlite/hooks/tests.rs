use super::*;
use crate::hooks::HookRunState;
use crate::sqlite::test_support::store;
use rustx_types::events::types::RuntimeEvent;
use rustx_types::hooks::{HookDecision, HookPhase};
use serde_json::json;

fn occurrence() -> HookOccurrence {
    HookOccurrence {
        key: "session-start".into(),
        phase: HookPhase::SessionStart,
        attempt_id: None,
        turn_id: None,
        phase_budget_seconds: rustx_types::Seconds::from_millis(100),
        rules: (0..2)
            .map(|index| FrozenHook {
                document: None,
                document_revision: None,
                ledger_anchor: None,
                scoped_rule_id: format!("user:{index}"),
                source_revision: "r1".into(),
                authored_rule: serde_json::json!({}),
                target: json!({"argv":["/bin/true"]}),
                tool_call_id: None,
                deadline_seconds: rustx_types::Seconds::from_millis(90),
                input: json!({"version":1}),
            })
            .collect(),
    }
}

#[test]
fn a_retired_claim_rejects_late_results_and_preserves_confirmed_evidence() {
    use crate::CanonicalStore;
    let store = store();
    store.initialize(&[]).unwrap();
    let plan = occurrence();
    let now = Utc::now();
    store.reserve_hook_occurrence(&plan, Some(now)).unwrap();
    for index in 0..2 {
        let HookClaimResult::Claimed(claim) = store
            .claim_hook_run(&plan.key, index, "first", now, 0)
            .unwrap()
        else {
            panic!("claim should succeed")
        };
        assert_eq!(
            store
                .claim_hook_run(&plan.key, index, "competing", now, 0)
                .unwrap(),
            HookClaimResult::AlreadyClaimed
        );
        let known = HookOutcome::Returned {
            reply: HookDecision::Allow,
        };
        if index == 1 {
            store.record_hook_result(&claim.fence, &known, 10).unwrap();
        }
        store
            .retire_hook_run(
                &plan.key,
                index,
                HookDisposition::DisplacedByRecoveryTerminal,
            )
            .unwrap();
        assert!(store.record_hook_result(&claim.fence, &known, 20).is_err());
        assert!(
            store
                .settle_hook_run(&claim.fence, HookDisposition::Applied)
                .is_err()
        );
        let rows = store.read_hook_runs(&plan.key).unwrap();
        assert_eq!(rows[index].state, HookRunState::Settled);
        assert_eq!(
            rows[index].outcome,
            Some(if index == 1 {
                known
            } else {
                HookOutcome::OutcomeUnknown
            })
        );
    }
}

#[test]
fn restart_preserves_the_first_runnable_instant_at_the_same_ledger_position() {
    use crate::{CanonicalStore, ConversationStore};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let id = store().conversation_id().clone();
    let store = SqliteConversationStore::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    let now = Utc::now();
    let plan = occurrence();
    store.reserve_hook_occurrence(&plan, None).unwrap();
    assert!(store.claim_hook_run(&plan.key, 0, "early", now, 0).is_err());
    store.start_hook_budget(&plan.key, now).unwrap();
    drop(store);
    let store = SqliteConversationStore::open(id.clone(), &path).unwrap();
    let later = now + chrono::Duration::milliseconds(97);
    store.start_hook_budget(&plan.key, later).unwrap();
    let HookClaimResult::Claimed(claim) = store
        .claim_hook_run(&plan.key, 0, "second", later, 0)
        .unwrap()
    else {
        panic!("positive remainder")
    };
    assert_eq!(claim.deadline_seconds.as_millis(), 3);
    store
        .record_hook_result(
            &claim.fence,
            &HookOutcome::Returned {
                reply: HookDecision::Allow,
            },
            99,
        )
        .unwrap();
    store
        .settle_hook_run(&claim.fence, HookDisposition::Applied)
        .unwrap();
    drop(store);
    let store = SqliteConversationStore::open(id, &path).unwrap();
    assert_eq!(
        store
            .claim_hook_run(
                &plan.key,
                1,
                "second",
                now - chrono::Duration::seconds(1),
                0
            )
            .unwrap(),
        HookClaimResult::BudgetExhausted
    );
    assert_eq!(
        store.read_hook_runs(&plan.key).unwrap()[1].outcome,
        Some(HookOutcome::PhaseBudgetExhausted)
    );
}

#[test]
fn attempt_terminal_retires_all_tool_runs_in_the_same_journal_commit() {
    use crate::sqlite::test_support::{envelope, response_start};
    use crate::{CanonicalStore, ConversationStore, JournalStore};
    use rustx_types::runtime::types::CancellationReason;
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "hooks");
    let now = Utc::now();
    for phase in [HookPhase::PreToolUse, HookPhase::PostToolUse] {
        let mut plan = occurrence();
        plan.key = format!("batch-{phase:?}");
        plan.attempt_id = Some(attempt.clone());
        plan.phase = phase;
        let mut extra = plan.rules[0].clone();
        extra.scoped_rule_id = "user:third".into();
        plan.rules.push(extra);
        store.reserve_hook_occurrence(&plan, Some(now)).unwrap();
        for ordinal in [1, 2] {
            let HookClaimResult::Claimed(claim) = store
                .claim_hook_run(&plan.key, ordinal, "worker", now, 0)
                .unwrap()
            else {
                panic!("pending")
            };
            if ordinal == 2 {
                let reply = if phase == HookPhase::PreToolUse {
                    HookDecision::Deny {
                        reason: "review".into(),
                    }
                } else {
                    HookDecision::Observe
                };
                store
                    .record_hook_result(&claim.fence, &HookOutcome::Returned { reply }, 1)
                    .unwrap();
            }
        }
    }
    store
        .append_event(envelope(
            store.conversation_id(),
            "terminal",
            Some(attempt.clone()),
            RuntimeEvent::AttemptCancelled {
                attempt_id: attempt,
                reason: CancellationReason::UserRequested,
            },
        ))
        .unwrap();
    for phase in [HookPhase::PreToolUse, HookPhase::PostToolUse] {
        let rows = store.read_hook_runs(&format!("batch-{phase:?}")).unwrap();
        assert!(rows.iter().all(|row| row.state == HookRunState::Settled));
        assert!(rows[0].outcome.is_none());
        assert_eq!(rows[1].outcome, Some(HookOutcome::OutcomeUnknown));
        assert!(matches!(
            rows[2].outcome,
            Some(HookOutcome::Returned { .. })
        ));
        assert_eq!(
            rows[2].disposition,
            Some(if phase == HookPhase::PostToolUse {
                HookDisposition::ObservedBeforeAttemptTerminal
            } else {
                HookDisposition::DisplacedByCancellation
            })
        );
    }
}

#[test]
fn rejected_prompt_and_retried_lookup_do_not_allocate_an_inbound_sequence() {
    use crate::hooks::{HookInputAction, HookSubmission, HookSubmissionStatus};
    use crate::{CanonicalStore, InboxStore};
    let store = store();
    store.initialize(&[]).unwrap();
    let mut plan = occurrence();
    plan.phase = HookPhase::UserPromptSubmit;
    plan.key = "app-server:rejected".into();
    plan.rules.truncate(1);
    let request = HookSubmission {
        action: HookInputAction::Queue,
        correlation: plan.key.clone(),
        content: crate::sqlite::test_support::draft("rejected").content,
    };
    let now = Utc::now();
    assert_eq!(
        store.reserve_hook_submission(&plan, &request, now).unwrap(),
        HookSubmissionReservation::Reserved
    );
    assert_eq!(
        store.reserve_hook_submission(&plan, &request, now).unwrap(),
        HookSubmissionReservation::AlreadyRecorded
    );
    assert_eq!(
        store.hook_submission_status(&plan.key).unwrap(),
        Some(HookSubmissionStatus::Checking)
    );
    let HookClaimResult::Claimed(claim) = store
        .claim_hook_run(&plan.key, 0, "worker", now, 0)
        .unwrap()
    else {
        panic!("claim required")
    };
    let rejected = HookOutcome::Returned {
        reply: HookDecision::Deny {
            reason: "refused".into(),
        },
    };
    store
        .record_hook_result(&claim.fence, &rejected, 1)
        .unwrap();
    store
        .record_submission_decision(
            &plan.key,
            Some("refused"),
            &[(claim.fence, HookDisposition::Denied)],
        )
        .unwrap();
    assert_eq!(
        store.hook_submission_status(&plan.key).unwrap(),
        Some(HookSubmissionStatus::Rejected {
            reason: "refused".into()
        })
    );
    assert_eq!(store.load_pending().unwrap(), []);
    assert!(store.lookup_inbound(&plan.key).unwrap().is_none());
    let next = store
        .accept_inbound(crate::sqlite::test_support::draft("next"))
        .unwrap();
    assert_eq!(next.sequence.get(), 1);
}

#[test]
fn recovered_readiness_budget_uses_monotonic_time_after_wall_clock_step() {
    use crate::{CanonicalStore, ConversationStore};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let id = store().conversation_id().clone();
    let writer = SqliteConversationStore::open(id.clone(), &path).unwrap();
    writer.initialize(&[]).unwrap();
    let plan = occurrence();
    let now = Utc::now();
    writer.reserve_hook_occurrence(&plan, Some(now)).unwrap();
    drop(writer);

    let recovered = SqliteConversationStore::open(id, &path).unwrap();
    recovered
        .recover_hook_owner(&plan.key, "recovered")
        .unwrap();
    let recovery_time = now + chrono::Duration::milliseconds(80);
    assert_eq!(
        recovered
            .checkpoint_hook_budget(&plan.key, recovery_time)
            .unwrap(),
        20
    );
    // Readiness uses real monotonic time. Even a wall-clock rollback below the
    // original runnable instant cannot give those 25 ms back to the phase.
    std::thread::sleep(std::time::Duration::from_millis(25));
    let claim = recovered
        .claim_hook_run(
            &plan.key,
            0,
            "recovered",
            now - chrono::Duration::seconds(1),
            25,
        )
        .unwrap();
    assert_eq!(claim, HookClaimResult::BudgetExhausted);
    assert!(
        recovered
            .read_hook_runs(&plan.key)
            .unwrap()
            .iter()
            .all(|run| run.state == HookRunState::Settled)
    );
}

#[test]
fn recovered_unprovable_budget_stays_exhausted_after_clock_recovers() {
    use crate::{CanonicalStore, ConversationStore};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let id = store().conversation_id().clone();
    let writer = SqliteConversationStore::open(id.clone(), &path).unwrap();
    writer.initialize(&[]).unwrap();
    let plan = occurrence();
    let now = Utc::now();
    writer.reserve_hook_occurrence(&plan, Some(now)).unwrap();
    drop(writer);
    let recovered = SqliteConversationStore::open(id, &path).unwrap();
    assert_eq!(
        recovered
            .checkpoint_hook_budget(&plan.key, now - chrono::Duration::milliseconds(1))
            .unwrap(),
        0
    );
    assert_eq!(recovered.checkpoint_hook_budget(&plan.key, now).unwrap(), 0);
    assert_eq!(
        recovered
            .claim_hook_run(&plan.key, 0, "recovered", now, 0)
            .unwrap(),
        HookClaimResult::BudgetExhausted
    );
}

#[test]
fn live_writer_readiness_budget_ignores_wall_clock_steps() {
    use crate::CanonicalStore;
    let writer = store();
    writer.initialize(&[]).unwrap();
    let mut plan = occurrence();
    plan.phase_budget_seconds = rustx_types::Seconds::from_secs(10);
    let now = Utc::now();
    writer.reserve_hook_occurrence(&plan, Some(now)).unwrap();
    assert!(
        writer
            .checkpoint_hook_budget(&plan.key, now + chrono::Duration::hours(1))
            .unwrap()
            > 0
    );
    assert!(matches!(
        writer
            .claim_hook_run(&plan.key, 0, "live", now - chrono::Duration::hours(1), 0)
            .unwrap(),
        HookClaimResult::Claimed(_)
    ));
}

#[test]
fn hook_state_lives_in_the_generic_tables_only() {
    use crate::CanonicalStore;
    let store = store();
    store.initialize(&[]).unwrap();
    let now = Utc::now();
    store
        .reserve_hook_occurrence(&occurrence(), Some(now))
        .unwrap();
    let connection = store.lock().unwrap();
    for table in ["hook_occurrences", "hook_submissions", "hook_runs"] {
        assert!(
            !crate::sqlite::schema::has_table(&connection, table).unwrap(),
            "{table}"
        );
    }
    let kinds: Vec<(String, i64)> = connection
        .prepare("SELECT kind, COUNT(*) FROM tasks GROUP BY kind ORDER BY kind")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        kinds,
        [
            ("hook_occurrence_seconds".to_owned(), 1),
            ("hook_run_seconds".to_owned(), 2)
        ]
    );
}

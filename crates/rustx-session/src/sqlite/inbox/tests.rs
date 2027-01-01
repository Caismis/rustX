//! Pending inbound inbox regressions of the SQLite store.

use std::sync::{Arc, Barrier};
use std::thread;

use crate::inbox::Submitted;
use crate::sqlite::test_support::*;
use crate::sqlite::*;
use crate::working_set::SurfaceRevision;
use crate::{PendingInboundRef, PendingMutationOutcome, PendingSteerScope};
use chrono::TimeZone;
use chrono::Utc;
use rustx_identity::{AttemptId, ConversationId};
use rustx_transcript::message::types::{InboundKind, MessageBlock, UserSource};

mod pending_transaction;

#[test]
fn fleet_retries_preserve_queued_and_adopted_receipts_across_reopen() {
    let key = "fleet:team:run:post:member";
    let body = "[Fleet team]\nexact body \n";
    for immediate in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fleet.db");
        let id = ConversationId::new("conv_129ce50d-d90b-7244-8587-63d3f10932a9");
        let store = Session::open(id.clone(), &path).unwrap();
        assert!(store.lookup_fleet(key, body).unwrap().is_none());
        let mut input = draft(body);
        input.source = UserSource::Fleet;
        input.correlation = Some(key.into());
        let first = if immediate {
            let Submitted::Started(receipt, start) =
                store.accept_and_start_fleet(input.clone(), false).unwrap()
            else {
                panic!("expected an immediate attempt")
            };
            let item = start.adopted.items.into_iter().next().unwrap();
            assert_eq!(item.message_id, receipt.message_id);
            item
        } else {
            let queued = store.accept_fleet(input.clone()).unwrap();
            let pending = store.load_pending().unwrap().pop().unwrap();
            assert_eq!(pending.sequence, queued.sequence);
            pending
        };
        assert_eq!(first.message.timestamp, Some(input.timestamp));
        assert_eq!(
            store.verified_pending_fleet(&first.message_id).unwrap(),
            !immediate
        );
        assert_eq!(store.verified_fleet(&first.message_id).unwrap(), immediate);
        drop(store);
        let store = Session::open(id, &path).unwrap();
        input.timestamp += chrono::Duration::days(1);
        for adopted in [immediate, true] {
            if adopted && !immediate {
                store.adopt_pending_batch(first.sequence, None).unwrap();
            }
            let before = store.read_events(None, 32).unwrap().events.len();
            let receipt = store.lookup_fleet(key, body).unwrap().unwrap();
            assert_eq!(receipt.message_id, first.message_id);
            assert_eq!(receipt.inbound_sequence, first.sequence);
            let Submitted::Accepted(retry) =
                store.accept_and_start_fleet(input.clone(), false).unwrap()
            else {
                panic!("a retry must not start another attempt")
            };
            assert!(retry.retried);
            assert_eq!(retry.message, first.message);
            assert_eq!(retry.sequence, first.sequence);
            assert_eq!(store.verified_fleet(&first.message_id).unwrap(), adopted);
            assert_eq!(store.load_pending().unwrap().len(), usize::from(!adopted));
            assert_eq!(store.read_events(None, 32).unwrap().events.len(), before);
            let mut changed = input.clone();
            changed.content = draft(body.trim_end()).content;
            assert!(matches!(
                store.accept_fleet(changed),
                Err(StoreError::CorrelationConflict { .. })
            ));
            assert!(matches!(
                store.lookup_fleet(key, body.trim_end()),
                Err(StoreError::CorrelationConflict { .. })
            ));
        }
    }
}

#[test]
fn concurrent_fleet_retries_allocate_one_native_sequence() {
    let store = store();
    let barrier = Arc::new(Barrier::new(2));
    let writers = [0, 1].map(|seconds| {
        let store = store.clone();
        let barrier = barrier.clone();
        thread::spawn(move || {
            let mut input = draft("same post");
            input.source = UserSource::Fleet;
            input.correlation = Some("fleet:team:run:post:member".into());
            input.timestamp += chrono::Duration::seconds(seconds);
            barrier.wait();
            store.accept_fleet(input).unwrap()
        })
    });
    let [left, right] = writers.map(|writer| writer.join().unwrap());
    assert_ne!(left.retried, right.retried);
    assert_eq!(left.message, right.message);
    assert_eq!(left.sequence, right.sequence);
    assert_eq!(store.load_pending().unwrap().len(), 1);
    assert_eq!(
        store.accept_inbound(draft("next")).unwrap().sequence.get(),
        2
    );
}

#[test]
fn ordinary_admission_cannot_claim_fleet_source_key_or_identity() {
    let store = store();
    let key = "fleet:team:run:post:member";
    let mut tag = draft("copy");
    tag.source = UserSource::Fleet;
    let mut correlation = draft("copy");
    correlation.correlation = Some(key.into());
    let mut identity = draft("copy");
    identity.message_id = Some(rustx_identity::MessageId::new(key));
    for malformed in [
        "fleet:post",
        "fleet:team:run::member",
        "fleet:team:run:post:member:extra",
    ] {
        let mut invalid = tag.clone();
        invalid.correlation = Some(malformed.into());
        assert!(store.accept_fleet(invalid).is_err());
        assert!(store.lookup_fleet(malformed, "copy").is_err());
    }
    for input in [tag, correlation, identity] {
        assert!(matches!(
            store.accept_inbound(input.clone()),
            Err(StoreError::InvalidReference(_))
        ));
        assert!(matches!(
            store.accept_and_start_attempt(input, false),
            Err(StoreError::InvalidReference(_))
        ));
    }
    assert!(!store.has_accepted_inbound().unwrap());
}

#[test]
fn two_connections_race_the_same_correlation_and_reopen_the_winner() {
    for other in ["original", "different"] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("input.db");
        let id = ConversationId::new("conv_129ce50d-d90b-7244-8587-63d3f10932a9");
        let key = "app-server:lost-reply";
        let barrier = Arc::new(Barrier::new(2));
        let input = |text| crate::InboundDraft {
            correlation: Some(key.into()),
            ..draft(text)
        };
        let writers = ["original", other].map(|text| {
            let store = Session::open(id.clone(), &db).unwrap();
            let draft = input(text);
            let barrier = barrier.clone();
            thread::spawn(move || {
                barrier.wait();
                (text, store.accept_inbound(draft))
            })
        });
        let results = writers.map(|join| join.join().unwrap());
        let winners: Vec<_> = results
            .iter()
            .filter(|(_, result)| result.as_ref().is_ok_and(|row| !row.retried))
            .collect();
        assert_eq!(winners.len(), 1);
        let (body, accepted) = winners[0];
        let accepted = accepted.as_ref().unwrap();
        for (text, result) in &results {
            if text == body {
                let row = result.as_ref().unwrap();
                assert_eq!(row.message_id, accepted.message_id);
                assert_eq!(row.sequence, accepted.sequence);
            } else {
                assert!(matches!(
                    result,
                    Err(StoreError::CorrelationConflict { .. })
                ));
            }
        }
        for pending in [true, false] {
            let store = Session::open(id.clone(), &db).unwrap();
            let receipt = store.lookup_inbound(key).unwrap().unwrap();
            assert_eq!(receipt.message_id, accepted.message_id);
            assert_eq!(receipt.inbound_sequence, accepted.sequence);
            assert_eq!(store.load_pending().unwrap().len(), usize::from(pending));
            let retry = store.accept_inbound(input(body)).unwrap();
            assert!(retry.retried);
            assert_eq!(retry.message_id, receipt.message_id);
            assert!(matches!(
                store.accept_inbound(input("conflict")),
                Err(StoreError::CorrelationConflict { .. })
            ));
            if pending {
                store.adopt_pending_batch(accepted.sequence, None).unwrap();
            }
            assert_eq!(store.load_canonical().unwrap().len(), 1);
        }
    }
}

#[test]
fn pending_edits_preserve_the_accepted_payload_for_retries_through_adoption() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("inbox.db");
    let id = ConversationId::generate();
    let open = || Session::open(id.clone(), &path).unwrap();
    let mut original = queued("one");
    original.content.extend(draft("two").content);
    original.correlation = Some("app-server:before-edit".into());
    let accepted = open().accept_inbound(original.clone()).unwrap();
    for (revision, body) in [(0, "first"), (1, "final")] {
        assert!(matches!(
            open()
                .edit_pending(&expected(accepted.sequence, revision), body)
                .unwrap(),
            PendingMutationOutcome::Applied { .. }
        ));
    }
    for pending in [true, false] {
        let store = open();
        let retried = store.accept_inbound(original.clone()).unwrap();
        assert!(retried.retried);
        assert_eq!(retried.sequence, accepted.sequence);
        assert_eq!(retried.message_id, accepted.message_id);
        assert_eq!(retried.message.content, draft("final").content);
        for body in ["onetwo", "first", "final"] {
            let conflict = crate::InboundDraft {
                content: draft(body).content,
                ..original.clone()
            };
            assert!(matches!(
                store.accept_inbound(conflict),
                Err(StoreError::CorrelationConflict { .. })
            ));
        }
        assert_eq!(store.load_pending().unwrap().len(), usize::from(pending));
        if pending {
            store.adopt_pending_batch(accepted.sequence, None).unwrap();
        }
        assert_eq!(store.load_canonical().unwrap().len(), 1);
    }
}

#[test]
fn correlated_attempt_admission_retry_returns_the_existing_acceptance() {
    let store = store();
    let mut correlated = draft("once");
    correlated.correlation = Some("app-server:retry-attempt".into());
    let Submitted::Started(first, _) = store
        .accept_and_start_attempt(correlated.clone(), false)
        .unwrap()
    else {
        panic!("expected an immediate attempt")
    };
    let event_count = store.read_events(None, 32).unwrap().events.len();

    let Submitted::Accepted(retried) = store
        .accept_and_start_attempt(correlated, false)
        .expect("a correlated retry returns the original acceptance")
    else {
        panic!("unexpected duplicate attempt")
    };
    assert!(retried.retried);
    assert_eq!(retried.message_id, first.message_id);
    assert_eq!(retried.sequence, first.inbound_sequence);
    assert_eq!(
        store.read_events(None, 32).unwrap().events.len(),
        event_count
    );
}

#[test]
fn ordinary_input_cannot_supply_runtime_archive_guidance() {
    use rustx_transcript::message::content::TextBlock;
    use rustx_transcript::message::types::UserContentBlock;
    let store = store();
    let mut input = draft("hello");
    input
        .content
        .push(UserContentBlock::RuntimeArchive(TextBlock {
            text: "unverified".into(),
        }));
    assert!(matches!(
        store.accept_inbound(input),
        Err(StoreError::InvalidReference(_))
    ));
    assert_eq!(store.load_pending().unwrap(), []);
}

#[test]
fn acceptance_and_adoption_share_durable_identity() {
    let store = store();
    let accepted = store.accept_inbound(draft("hello")).unwrap();
    let adopted = store.adopt_pending_batch(accepted.sequence, None).unwrap();
    assert_eq!(adopted.items.len(), 1);
    assert_eq!(adopted.canonical_receipts.len(), 1);
    assert_eq!(adopted.canonical_receipts[0].ledger_position, 1);
    assert!(adopted.canonical_receipts[0].observation.is_none());
    assert!(adopted.pending_observation.is_none());
    assert_eq!(
        store.load_pending().unwrap(),
        [] as [crate::inbox::PendingInboundItem; 0]
    );
    assert_eq!(store.load_head().unwrap().active_message_ids.len(), 1);
}

#[test]
fn acceptance_watermark_is_monotonic_across_adoption() {
    let store = store();
    assert!(
        !store.has_accepted_inbound().unwrap(),
        "a fresh conversation has never accepted work"
    );

    let accepted = store.accept_inbound(draft("work")).unwrap();
    assert!(
        store.has_accepted_inbound().unwrap(),
        "the acceptance commit advances the watermark"
    );

    let adopted = store.adopt_pending_batch(accepted.sequence, None).unwrap();
    assert_eq!(adopted.items.len(), 1);
    assert_eq!(
        store.load_pending().unwrap(),
        [] as [crate::inbox::PendingInboundItem; 0]
    );
    assert!(
        store.has_accepted_inbound().unwrap(),
        "adoption cannot rewind the acceptance fact"
    );
}

#[test]
fn lineage_seeding_is_not_an_acceptance() {
    let store = store();
    store
        .initialize_lineage(&crate::LineageSeed::history(vec![user_message(
            "seeded-user",
            "seeded history",
        )]))
        .unwrap();
    assert_eq!(store.load_canonical().unwrap().len(), 1);
    assert!(
        !store.has_accepted_inbound().unwrap(),
        "a seeded lineage carries history without any acceptance"
    );
}

#[test]
fn inbound_adoption_fault_keeps_pending_and_surface_atomic() {
    let store = store();
    store.arm_fail_next_accept_commit();
    assert!(store.accept_inbound(draft("not committed")).is_err());
    assert_eq!(
        store.load_pending().unwrap(),
        [] as [crate::inbox::PendingInboundItem; 0]
    );

    let accepted = store.accept_inbound(draft("pending")).unwrap();
    store.arm_fail_next_adopt_commit();
    assert!(store.adopt_pending_batch(accepted.sequence, None,).is_err());
    assert_eq!(store.load_pending().unwrap().len(), 1);
    assert_eq!(
        store.load_canonical().unwrap(),
        [] as [rustx_transcript::message::types::MessageBlock; 0]
    );
    assert_eq!(
        store.load_head().unwrap().revision,
        SurfaceRevision::INITIAL
    );

    let adopted = store.adopt_pending_batch(accepted.sequence, None).unwrap();
    assert_eq!(adopted.items.len(), 1);
    assert_eq!(
        store.load_pending().unwrap(),
        [] as [crate::inbox::PendingInboundItem; 0]
    );
    assert_eq!(store.load_head().unwrap().active_message_ids.len(), 1);
}

#[test]
fn t14_t15_t20_pending_native_receipt_refills_head_without_a_body_mirror() {
    let id = ConversationId::new("conv_2be184c1-ab11-725b-82c3-81daea936186");
    let store = Session::in_memory(id).unwrap();
    store.observe_commits();
    let time = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
    let mut accepted = Vec::new();
    for index in 0..73 {
        let item = store
            .accept_inbound(crate::InboundDraft {
                message_id: None,
                source: rustx_transcript::message::types::UserSource::Human,
                kind: rustx_transcript::message::types::InboundKind::Message,
                content: vec![rustx_transcript::message::types::UserContentBlock::Text(
                    rustx_transcript::message::content::TextBlock {
                        text: format!("pending{index}"),
                    },
                )],
                timestamp: time,
                correlation: None,
            })
            .unwrap();
        let receipt = item
            .pending_observation
            .as_ref()
            .expect("native indexed pending receipt");
        assert_eq!(receipt.total, index + 1);
        assert!(receipt.head.len() <= 32);
        assert_eq!(
            receipt.selected.as_ref().unwrap().sequence,
            item.sequence.get()
        );
        assert!(receipt
            .head
            .iter()
            .all(|header| header.message.locator.is_none() && header.message.content.is_empty()));
        accepted.push(item);
    }
    let first = &accepted[0];
    let removed = store
        .remove_pending(&crate::PendingInboundRef {
            sequence: first.sequence,
            revision: 0,
        })
        .unwrap();
    let crate::PendingMutationOutcome::Applied {
        pending_observation: Some(receipt),
        ..
    } = removed
    else {
        panic!("native pending removal receipt")
    };
    assert_eq!(receipt.total, 72);
    assert_eq!(receipt.removed_sequence, Some(1));
    assert_eq!(first.transcript_cursor, None);
    assert_eq!(
        (
            receipt.head.first().unwrap().sequence,
            receipt.head.last().unwrap().sequence
        ),
        (2, 33)
    );
    assert_eq!(
        accepted
            .last()
            .unwrap()
            .pending_observation
            .as_ref()
            .unwrap()
            .total,
        73,
        "capture evidence remains immutable"
    );
}

#[test]
fn goal_resume_retains_the_blocker_and_no_ops_publish_nothing() {
    use rustx_events::goal_lifecycle::{GoalMutation, GoalWrite};
    use rustx_transcript::goal::{GoalActivation, GoalOrigin};
    let store = store();
    let created = store
        .write_goal(GoalWrite::Create {
            objective: "Deliver".into(),
            budget: 3,
            origin: GoalOrigin::RuntimeControl,
        })
        .unwrap()
        .0
        .unwrap();
    let mutate = |expected, mutation| {
        store
            .write_goal(GoalWrite::Mutate { expected, mutation })
            .unwrap()
    };
    let blocked = mutate(
        created.reference.clone(),
        GoalMutation::Block {
            reason: "Missing access".into(),
        },
    )
    .0
    .unwrap();
    assert_eq!(blocked.activation, GoalActivation::Disarmed);
    let resumed = mutate(blocked.reference.clone(), GoalMutation::Resume)
        .0
        .unwrap();
    assert_eq!(resumed.activation, GoalActivation::Armed);
    assert!(resumed.blocked_reason.is_none());
    let before = store.read_events(None, 32).unwrap().events;
    let (same, receipt) = mutate(resumed.reference.clone(), GoalMutation::Resume);
    assert_eq!(same.unwrap(), resumed);
    assert!(receipt.is_none());
    let (stale, receipt) = mutate(created.reference, GoalMutation::Complete);
    assert!(stale.is_err());
    assert!(receipt.is_none());
    assert_eq!(store.load_goal().unwrap(), Some(resumed));
    assert_eq!(store.read_events(None, 32).unwrap().events, before);
    let saved = crate::records::documents::read_document(
        &store.lock().unwrap(),
        store.conversation_id.as_str(),
        "goal_blocker",
        &format!("{}:{}", blocked.reference.id, blocked.reference.revision),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        serde_json::from_str::<String>(&saved.content).unwrap(),
        "Missing access"
    );
}

#[test]
fn t14_t20_goal_receipt_owns_pending_and_journal_atomically() {
    let store = store();
    store.observe_commits();
    let (result, receipt) = store
        .write_goal(rustx_events::goal_lifecycle::GoalWrite::Create {
            objective: "goal objective".into(),
            budget: 3,
            origin: rustx_transcript::goal::GoalOrigin::RuntimeControl,
        })
        .unwrap();
    let goal = result.unwrap();
    let receipt = receipt.unwrap();
    assert_eq!(
        receipt.view.current.as_ref().unwrap().reference,
        goal.reference
    );
    assert!(receipt.pending.is_none());
    assert_eq!(receipt.native.as_ref().unwrap().journal_range, Some((1, 1)));
    let accepted = store
        .accept_goal_round(
            &goal.reference,
            crate::InboundDraft {
                message_id: None,
                source: rustx_transcript::message::types::UserSource::Runtime,
                kind: rustx_transcript::message::types::InboundKind::GoalContinuation(
                    goal.reference.clone(),
                ),
                content: vec![rustx_transcript::message::types::UserContentBlock::Text(
                    rustx_transcript::message::content::TextBlock {
                        text: "continue".into(),
                    },
                )],
                timestamp: Utc.with_ymd_and_hms(2026, 8, 27, 6, 0, 0).unwrap(),
                correlation: None,
            },
        )
        .unwrap()
        .unwrap();
    let receipt = accepted.goal_observation.as_ref().unwrap();
    let current = receipt.view.current.as_ref().unwrap();
    assert_eq!(current.reference.revision, goal.reference.revision + 1);
    assert_eq!(current.autonomous_rounds_consumed, 1);
    let pending = receipt.pending.as_ref().unwrap();
    assert_eq!(pending.read_cut, accepted.read_cut);
    assert_eq!(pending.total, 1);
    assert_eq!(
        pending.selected.as_ref().unwrap().sequence,
        accepted.sequence.get()
    );
    let native = receipt.native.as_ref().unwrap();
    assert_eq!(native.read_cut.read, accepted.read_cut);
    assert_eq!(native.journal_range, Some((2, 2)));

    let attempt = AttemptId::for_conversation(store.conversation_id(), 0);
    let start = store
        .start_pending(accepted.sequence, attempt, Utc::now())
        .unwrap()
        .unwrap();
    assert_eq!(start.ready.goal.as_ref(), Some(&current.reference));
    let task = store.dispatch_state(None).unwrap().task.unwrap();
    assert_eq!(task.goal, start.ready.goal);
    store.arm_fail_event_times(1);
    assert!(store.stop_goal_round(current.reference.clone()).is_err());
    assert!(!store.admission_stopped().unwrap());
    assert_eq!(
        store.load_goal().unwrap().unwrap().reference,
        current.reference
    );
    let (paused, _) = store
        .stop_goal_round(current.reference.clone())
        .unwrap()
        .unwrap();
    assert!(store.admission_stopped().unwrap());
    assert_eq!(paused.phase, rustx_transcript::goal::GoalPhase::Paused);
    assert!(
        store
            .stop_goal_round(current.reference.clone())
            .unwrap()
            .is_none()
    );
    assert_eq!(store.load_goal().unwrap(), Some(paused));
}

#[test]
fn active_steering_adopts_exact_rows_and_keeps_interleaved_queue_pending() {
    let store = store();
    let first = store.accept_inbound(draft("steer-before")).unwrap();
    let mut queued = draft("explicit-next-attempt");
    queued.kind = rustx_transcript::message::types::InboundKind::QueuedMessage;
    let queued = store.accept_inbound(queued).unwrap();
    let last = store.accept_inbound(draft("steer-after")).unwrap();
    let adopted = store
        .adopt_pending_batch(
            last.sequence,
            Some(rustx_identity::AttemptId::new("active")),
        )
        .unwrap();
    assert_eq!(
        adopted
            .items
            .iter()
            .map(|item| item.sequence)
            .collect::<Vec<_>>(),
        vec![first.sequence, last.sequence]
    );
    assert_eq!(
        store
            .load_pending()
            .unwrap()
            .iter()
            .map(|item| item.sequence)
            .collect::<Vec<_>>(),
        vec![queued.sequence]
    );
    let next = store.adopt_pending_batch(queued.sequence, None).unwrap();
    assert_eq!(next.items.len(), 1);
    assert_eq!(next.items[0].sequence, queued.sequence);
    assert_eq!(
        store.load_pending().unwrap(),
        [] as [crate::inbox::PendingInboundItem; 0]
    );
    assert_eq!(store.load_canonical().unwrap().len(), 3);
}

#[test]
fn reopened_chat_and_model_input_share_the_adoption_order() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("adoption.db");
    let conversation = ConversationId::new("conv_129ce50d-d90b-7244-8587-63d3f10932a9");
    let store = Session::open(conversation.clone(), &path).unwrap();
    let queued = store.accept_inbound(queued("next turn")).unwrap();
    let steer = store.accept_inbound(draft("next step")).unwrap();
    store
        .append_canonical(&assistant_message("before-adoption", "original reply"))
        .unwrap();
    assert_eq!(
        store.load_transcript_page(None, 8).unwrap().entries.len(),
        1
    );
    drop(store);
    let store = Session::open(conversation.clone(), &path).unwrap();
    store.adopt_pending_batch(steer.sequence, None).unwrap();
    assert_eq!(store.load_pending().unwrap()[0].sequence, queued.sequence);
    store.adopt_pending_batch(queued.sequence, None).unwrap();
    drop(store);
    let store = Session::open(conversation, &path).unwrap();
    let ids = message_ids(&store);
    assert_eq!(
        ids,
        [
            "before-adoption",
            steer.message_id.as_str(),
            queued.message_id.as_str()
        ]
    );
    let transcript = store.load_transcript_page(None, 8).unwrap();
    assert_eq!(transcript.entries.len(), ids.len());
    for (entry, id) in transcript.entries.iter().zip(ids) {
        let crate::TranscriptItem::Message { message } = &entry.item else {
            panic!("expected adopted chat message");
        };
        assert_eq!(message.id().as_str(), id);
    }
}

fn queued(text: &str) -> crate::InboundDraft {
    let mut draft = draft(text);
    draft.kind = InboundKind::QueuedMessage;
    draft
}

fn expected(sequence: crate::inbound::InboundSequence, revision: u64) -> PendingInboundRef {
    PendingInboundRef { sequence, revision }
}

fn steer_row(
    store: &Session,
    sequence: crate::inbound::InboundSequence,
    revision: u64,
) -> PendingMutationOutcome {
    store
        .steer_pending(&PendingSteerScope::Row {
            expected: expected(sequence, revision),
        })
        .unwrap()
}

fn message_ids(store: &Session) -> Vec<String> {
    store
        .load_canonical()
        .unwrap()
        .iter()
        .map(|message| message.id().as_str().to_owned())
        .collect()
}

#[test]
fn steer_all_respects_the_observed_queue_boundary_after_a_text_edit() {
    let store = store();
    let mut first = queued("first");
    first.content.extend(draft(" part").content);
    let first = store.accept_inbound(first).unwrap();
    let later = store.accept_inbound(queued("later")).unwrap();
    assert!(matches!(
        store
            .edit_pending(&expected(first.sequence, 0), "edited")
            .unwrap(),
        PendingMutationOutcome::Applied { .. }
    ));
    store
        .steer_pending(&PendingSteerScope::All {
            through: first.sequence,
        })
        .unwrap();
    let rows = store.load_pending().unwrap();
    assert_eq!(rows[0].message.kind, InboundKind::Message);
    assert_eq!(rows[0].message.content, draft("edited").content);
    assert_eq!(rows[1].message_id, later.message_id);
    assert_eq!(rows[1].message.kind, InboundKind::QueuedMessage);
}

#[test]
fn steering_a_queued_row_keeps_identity_sequence_and_order() {
    let store = store();
    store.observe_commits();
    let before = store.accept_inbound(draft("steer-before")).unwrap();
    let queued = store.accept_inbound(queued("promote-me")).unwrap();
    let after = store.accept_inbound(draft("steer-after")).unwrap();
    let outcome = steer_row(&store, queued.sequence, 0);
    assert!(matches!(outcome, PendingMutationOutcome::Applied { .. }));
    let pending = store.load_pending().unwrap();
    assert_eq!(pending.len(), 3);
    assert_eq!(pending[0].sequence, before.sequence);
    assert_eq!(pending[0].message.kind, InboundKind::Message);
    assert_eq!(pending[1].message_id, queued.message_id);
    assert_eq!(pending[1].sequence, queued.sequence);
    assert_eq!(pending[1].revision, 1);
    assert_eq!(pending[1].message.kind, InboundKind::Message);
    assert_eq!(pending[1].message.id, queued.message_id);
    assert_eq!(pending[2].sequence, after.sequence);
    let selected = store
        .select_pending_batch()
        .unwrap()
        .unwrap()
        .for_step()
        .unwrap();
    assert_eq!(
        selected
            .items
            .iter()
            .map(|item| item.sequence)
            .collect::<Vec<_>>(),
        [before.sequence, after.sequence, queued.sequence]
    );
    let PendingMutationOutcome::Applied {
        pending_observation,
        ..
    } = outcome
    else {
        unreachable!("applied")
    };
    let pending_observation = pending_observation.unwrap();
    let header = pending_observation
        .head
        .iter()
        .find(|header| header.sequence == queued.sequence.get())
        .unwrap();
    let MessageBlock::User(displayed) = header.message.display.as_ref().unwrap() else {
        panic!("steered row must stay a user message")
    };
    assert_eq!(displayed.kind, InboundKind::Message);
    assert_eq!(displayed.id, queued.message_id);
}

#[test]
fn steer_all_promotes_only_eligible_queued_rows_in_sequence_order() {
    let store = store();
    let first = store.accept_inbound(queued("first")).unwrap();
    let steering = store.accept_inbound(draft("already-steering")).unwrap();
    let mut runtime = queued("runtime-owned");
    runtime.source = UserSource::Runtime;
    let runtime = store.accept_inbound(runtime).unwrap();
    let mut foreign = queued("foreign-correlation");
    foreign.correlation = Some("other:1".into());
    let foreign = store.accept_inbound(foreign).unwrap();
    let mut correlated = queued("app-server-row");
    correlated.correlation = Some("app-server:input-1".into());
    let correlated = store.accept_inbound(correlated).unwrap();
    let outcome = store
        .steer_pending(&PendingSteerScope::All {
            through: correlated.sequence,
        })
        .unwrap();
    assert!(matches!(outcome, PendingMutationOutcome::Applied { .. }));
    let pending = store.load_pending().unwrap();
    assert_eq!(
        pending
            .iter()
            .map(|item| (
                item.sequence,
                item.message_id.clone(),
                item.message.kind.clone(),
                item.revision,
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                first.sequence,
                first.message_id.clone(),
                InboundKind::Message,
                1
            ),
            (
                steering.sequence,
                steering.message_id.clone(),
                InboundKind::Message,
                0,
            ),
            (
                runtime.sequence,
                runtime.message_id.clone(),
                InboundKind::QueuedMessage,
                0,
            ),
            (
                foreign.sequence,
                foreign.message_id.clone(),
                InboundKind::QueuedMessage,
                0,
            ),
            (
                correlated.sequence,
                correlated.message_id.clone(),
                InboundKind::Message,
                1,
            ),
        ]
    );
    let again = store
        .steer_pending(&PendingSteerScope::All {
            through: correlated.sequence,
        })
        .unwrap();
    assert!(matches!(again, PendingMutationOutcome::Applied { .. }));
    assert_eq!(store.load_pending().unwrap()[0].revision, 1);
    let adopted = store
        .adopt_pending_batch(correlated.sequence, Some(AttemptId::new("active")))
        .unwrap();
    assert_eq!(
        adopted
            .items
            .iter()
            .map(|item| item.message_id.clone())
            .collect::<Vec<_>>(),
        vec![steering.message_id, first.message_id, correlated.message_id]
    );
    assert_eq!(message_ids(&store).len(), 3);
    assert_eq!(
        store
            .load_pending()
            .unwrap()
            .iter()
            .map(|item| item.message_id.clone())
            .collect::<Vec<_>>(),
        vec![runtime.message_id, foreign.message_id]
    );
}

#[test]
fn row_steer_retries_and_conflicts_do_not_insert_a_second_occurrence() {
    let store = store();
    let queued = store.accept_inbound(queued("once")).unwrap();
    assert!(matches!(
        steer_row(&store, queued.sequence, 7),
        PendingMutationOutcome::Conflict
    ));
    assert_eq!(store.load_pending().unwrap()[0].revision, 0);
    assert!(matches!(
        steer_row(&store, queued.sequence, 0),
        PendingMutationOutcome::Applied { .. }
    ));
    assert!(matches!(
        steer_row(&store, queued.sequence, 0),
        PendingMutationOutcome::Conflict
    ));
    assert!(matches!(
        steer_row(&store, queued.sequence, 1),
        PendingMutationOutcome::InvalidItem
    ));
    assert!(matches!(
        steer_row(&store, crate::inbound::InboundSequence::new(99), 0,),
        PendingMutationOutcome::NotPending
    ));
    assert_eq!(store.load_pending().unwrap().len(), 1);
    let adopted = store
        .adopt_pending_batch(queued.sequence, Some(AttemptId::new("active")))
        .unwrap();
    assert_eq!(adopted.items.len(), 1);
    assert_eq!(adopted.items[0].message_id, queued.message_id);
    assert!(matches!(
        steer_row(&store, queued.sequence, 1),
        PendingMutationOutcome::NotPending
    ));
    assert_eq!(
        message_ids(&store),
        vec![queued.message_id.as_str().to_owned()]
    );
    let again = store
        .adopt_pending_batch(queued.sequence, Some(AttemptId::new("active")))
        .unwrap();
    assert_eq!(again.items, [] as [crate::PendingInboundItem; 0]);
    assert_eq!(message_ids(&store).len(), 1);
}

#[test]
fn steer_races_adoption_and_retries_without_double_delivery() {
    let store = Arc::new(store());
    let first = store.accept_inbound(queued("race")).unwrap();
    let id = first.message_id;
    let sequence = first.sequence;
    let started = Arc::new(Barrier::new(3));
    let steer = {
        let store = Arc::clone(&store);
        let started = Arc::clone(&started);
        thread::spawn(move || {
            started.wait();
            store.steer_pending(&PendingSteerScope::Row {
                expected: expected(sequence, 0),
            })
        })
    };
    let adopt = {
        let store = Arc::clone(&store);
        let started = Arc::clone(&started);
        thread::spawn(move || {
            started.wait();
            store.adopt_pending_batch(sequence, Some(AttemptId::new("active")))
        })
    };
    started.wait();
    steer.join().unwrap().unwrap();
    adopt.join().unwrap().unwrap();
    if !store.load_pending().unwrap().is_empty() {
        store
            .adopt_pending_batch(sequence, Some(AttemptId::new("active")))
            .unwrap();
    }
    assert_eq!(message_ids(&store), vec![id.as_str().to_owned()]);
    assert!(matches!(
        store
            .steer_pending(&PendingSteerScope::All { through: sequence })
            .unwrap(),
        PendingMutationOutcome::Applied { .. }
    ));
    assert_eq!(
        store.load_pending().unwrap(),
        [] as [crate::PendingInboundItem; 0]
    );
    assert_eq!(message_ids(&store).len(), 1);

    let queued = store.accept_inbound(queued("full-adopt-race")).unwrap();
    let id = queued.message_id.clone();
    let sequence = queued.sequence;
    let started = Arc::new(Barrier::new(3));
    let steer = {
        let store = Arc::clone(&store);
        let started = Arc::clone(&started);
        thread::spawn(move || {
            started.wait();
            store.steer_pending(&PendingSteerScope::All { through: sequence })
        })
    };
    let adopt = {
        let store = Arc::clone(&store);
        let started = Arc::clone(&started);
        thread::spawn(move || {
            started.wait();
            store.adopt_pending_batch(sequence, None)
        })
    };
    started.wait();
    steer.join().unwrap().unwrap();
    adopt.join().unwrap().unwrap();
    if !store.load_pending().unwrap().is_empty() {
        store.adopt_pending_batch(sequence, None).unwrap();
    }
    let ids = message_ids(&store);
    assert_eq!(
        ids.iter()
            .filter(|item| item.as_str() == id.as_str())
            .count(),
        1
    );
}

#[test]
fn passive_input_waits_for_work_and_direct_input_leaves_both_followups() {
    let store = store();
    let mut passive = draft("passive");
    passive.source = UserSource::Runtime;
    passive.kind = InboundKind::Inject;
    let passive = store.accept_inbound(passive).unwrap();
    let batch = store.select_pending_batch().unwrap().unwrap();
    assert!(batch.clone().for_idle().is_none());
    assert_eq!(
        batch.for_step().unwrap().items[0].sequence,
        passive.sequence
    );
    let first = store.accept_inbound(queued("first")).unwrap();
    let second = store.accept_inbound(queued("second")).unwrap();
    let Submitted::Accepted(direct) = store
        .accept_and_start_attempt(draft("direct"), false)
        .unwrap()
    else {
        panic!("passive input must be grouped at request time")
    };
    let selected = store
        .select_pending_batch()
        .unwrap()
        .unwrap()
        .for_idle()
        .unwrap();
    assert_eq!(
        selected
            .items
            .iter()
            .map(|item| item.sequence)
            .collect::<Vec<_>>(),
        [passive.sequence, direct.sequence]
    );
    assert_eq!(
        store
            .load_pending()
            .unwrap()
            .iter()
            .map(|item| item.sequence)
            .collect::<Vec<_>>(),
        [
            passive.sequence,
            first.sequence,
            second.sequence,
            direct.sequence
        ]
    );
}

#[test]
fn later_inject_does_not_expand_followup_selection() {
    let store = store();
    let first = store.accept_inbound(queued("first")).unwrap();
    let second = store.accept_inbound(queued("second")).unwrap();
    let mut passive = draft("passive");
    passive.source = UserSource::Runtime;
    passive.kind = InboundKind::Inject;
    let passive = store.accept_inbound(passive).unwrap();
    let batch = store
        .select_pending_batch()
        .unwrap()
        .unwrap()
        .for_idle()
        .unwrap();
    assert_eq!(batch.watermark, passive.sequence);
    assert_eq!(
        batch
            .items
            .iter()
            .map(|item| item.sequence)
            .collect::<Vec<_>>(),
        [passive.sequence, first.sequence]
    );
    let claim = store.adopt_pending_batch(batch.watermark, None).unwrap();
    assert!(claim.adoption.is_none());
    assert_eq!(
        store
            .load_pending()
            .unwrap()
            .iter()
            .map(|item| item.sequence)
            .collect::<Vec<_>>(),
        [first.sequence, second.sequence, passive.sequence]
    );
}

#[test]
fn stop_survives_recovery_and_correlation_retry_until_new_human_input() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("stopped.db");
    let id = store().conversation_id().clone();
    let store = Session::open(id.clone(), &path).unwrap();
    let mut original = draft("earlier");
    original.correlation = Some("app-server:earlier".into());
    store.accept_inbound(original.clone()).unwrap();
    store.stop_admission().unwrap();
    drop(store);

    let reopened = Session::open(id, &path).unwrap();
    crate::recovery::attach(
        &reopened,
        &rustx_transcript::runtime::types::SystemClock,
        &[],
        false,
    )
    .unwrap();
    assert!(reopened.accept_inbound(original).unwrap().retried);
    reopened.accept_inbound(queued("later")).unwrap();
    let mut result = draft("required");
    result.kind = InboundKind::RequiredResult;
    result.source = UserSource::Runtime;
    reopened.accept_inbound(result).unwrap();
    assert!(reopened.admission_stopped().unwrap());
    reopened.accept_inbound(draft("resume")).unwrap();
    assert!(!reopened.admission_stopped().unwrap());
    assert_eq!(reopened.load_pending().unwrap().len(), 4);
}

#[test]
fn passive_result_does_not_block_an_armed_goal() {
    use rustx_transcript::tools::background::{BackgroundLifecycle, JobIntent};
    let store = store();
    let (goal, _) = store
        .write_goal(rustx_events::goal_lifecycle::GoalWrite::Create {
            objective: "continue".into(),
            budget: 1,
            origin: rustx_transcript::goal::GoalOrigin::RuntimeControl,
        })
        .unwrap();
    let mut info = draft("recorded result");
    info.kind = JobIntent::RecordOnly
        .trigger(BackgroundLifecycle::Succeeded)
        .unwrap()
        .inbound_kind();
    info.source = UserSource::Runtime;
    let info = store.accept_inbound(info).unwrap();
    assert!(
        store
            .select_pending_batch()
            .unwrap()
            .unwrap()
            .for_idle()
            .is_none()
    );
    let reference = goal.unwrap().reference;
    let mut round = draft("continue");
    round.source = UserSource::Runtime;
    round.kind = InboundKind::GoalContinuation(reference.clone());
    let accepted = store.accept_goal_round(&reference, round).unwrap().unwrap();
    let batch = store
        .select_pending_batch()
        .unwrap()
        .unwrap()
        .for_idle()
        .unwrap();
    assert_eq!(
        batch
            .items
            .iter()
            .map(|item| item.sequence)
            .collect::<Vec<_>>(),
        [info.sequence, accepted.sequence]
    );
}

#[test]
fn adopted_producer_receipts_match_live_descriptors_and_reopened_history() {
    use crate::observation::transcript::{
        ViewInboundReceipt, ViewMessageDescriptor, transcript_header_view,
    };
    use rustx_identity::MessageId;
    use rustx_transcript::message::types::ProducerTrigger;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("receipts.db");
    let id = store().conversation_id().clone();
    let store = Session::open(id.clone(), &path).unwrap();
    store.observe_commits();
    let mut human = draft("steer");
    human.correlation = Some("app-server:steer-1".into());
    let accepted = store.accept_inbound(human).unwrap();
    let human = store.adopt_pending_batch(accepted.sequence, None).unwrap();
    let header = &human.canonical_receipts[0]
        .observation
        .as_ref()
        .unwrap()
        .head[0];
    assert_eq!(header.input_id.as_deref(), Some("steer-1"));
    assert_eq!(header.inbound, None);
    let mut passive = draft("information");
    passive.correlation = Some("app-server:nonhuman".into());
    passive.source = UserSource::Runtime;
    passive.kind = InboundKind::Inject;
    store.accept_inbound(passive).unwrap();
    let mut followup = draft("result after close");
    let agent_id = rustx_identity::AgentId::new("child");
    followup.source = UserSource::Agent {
        agent_id: agent_id.clone(),
    };
    followup.kind = InboundKind::RequiredResult;
    followup.message_id = Some(MessageId::new("x".repeat(300)));
    let accepted = store.accept_inbound(followup).unwrap();
    assert_eq!(accepted.message.kind, InboundKind::QueuedMessage);
    let writer = store.clone();
    let (adopted, _) = store
        .write_batch(move |tx| writer.adopt_pending_tx(tx, accepted.sequence, None, true))
        .unwrap();
    let live = &adopted.canonical_receipts[0]
        .observation
        .as_ref()
        .unwrap()
        .head;
    assert_eq!(live.len(), 2);
    assert_eq!(live[0].ledger_position, Some(2));
    let information = ViewInboundReceipt {
        trigger: ProducerTrigger::Information,
        followup: false,
    };
    assert_eq!(live[0].inbound, Some(information));
    assert_eq!(live[0].input_id, None);
    let deferred = ViewMessageDescriptor::from_header(&live[1]).unwrap();
    assert_eq!(
        deferred.inbound,
        Some(ViewInboundReceipt {
            trigger: ProducerTrigger::Continuation,
            followup: true,
        })
    );
    assert_eq!(deferred.source_label.as_deref(), Some("agent"));
    assert_eq!(deferred.agent_id, Some(agent_id));
    drop(store);

    let reopened = Session::open(id, &path).unwrap();
    let cut = reopened.observation_read_cut().unwrap();
    let replay = transcript_header_view(reopened.transcript_header_page(&cut, None, 8).unwrap());
    assert_eq!(replay.entries.len(), 2);
    assert_eq!(replay.entries[0].input_id, header.input_id);
    assert_eq!(replay.entries[1].inbound, Some(information));
    assert_eq!(replay.deferred_entries.len(), 1);
    let replayed = crate::observation::bounded::decode_domain_value::<ViewMessageDescriptor>(
        replay.deferred_entries[0].value.clone().unwrap(),
    )
    .unwrap();
    assert_eq!(replayed, deferred);
    assert_eq!(
        reopened.load_pending().unwrap(),
        [] as [crate::PendingInboundItem; 0]
    );
}

#[test]
fn followup_page_matches_admission_after_result_conversion_and_reopen() {
    use crate::observation::{NativeObservationBatch, PendingPosition};
    use rustx_events::types::RuntimeEvent;
    use rustx_transcript::model::finish::ModelFinishReason;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("followups.db");
    let id = store().conversation_id().clone();
    let store = Session::open(id.clone(), &path).unwrap();
    store.observe_commits();
    let attempt = response_start(&store, "conversion");
    let mut result = draft("result");
    result.source = UserSource::Runtime;
    result.kind = InboundKind::Actionable;
    let result = store.accept_inbound(result).unwrap();
    let human = store.accept_inbound(queued("human")).unwrap();
    let before = human.pending_observation.as_ref().unwrap();
    assert_eq!(before.followup_total, 1);
    let terminal = store
        .append_fixture_event(envelope(
            &id,
            "end",
            Some(attempt.clone()),
            RuntimeEvent::AttemptCompleted {
                attempt_id: attempt,
                finish_reason: ModelFinishReason::Stop,
            },
        ))
        .unwrap();
    let batch = terminal
        .observation
        .as_ref()
        .unwrap()
        .get::<NativeObservationBatch>()
        .unwrap();
    let live = batch.pending.as_ref().unwrap();
    assert_eq!(live.followup_total, 2);
    assert_eq!(live.head[0].sequence, result.sequence.get());
    assert_eq!(live.followups[0].sequence, human.sequence.get());
    assert_eq!(live.followups[1].sequence, result.sequence.get());
    assert!(matches!(
        store.pending_header_page(&before.read_cut, PendingPosition::FollowupOffset(0), 1),
        Err(StoreError::ObservationCutExpired)
    ));
    drop(store);
    let store = Session::open(id, &path).unwrap();
    let page = store
        .pending_header_page(&live.read_cut, PendingPosition::FollowupOffset(0), 1)
        .unwrap();
    assert_eq!(page.total, 2);
    assert_eq!(page.next_offset, Some(1));
    assert_eq!(page.headers[0].sequence, human.sequence.get());
    assert_eq!(
        store
            .select_pending_batch()
            .unwrap()
            .unwrap()
            .for_idle()
            .unwrap()
            .items[0]
            .sequence,
        human.sequence
    );
    let next = store
        .pending_header_page(&live.read_cut, PendingPosition::FollowupOffset(1), 1)
        .unwrap();
    assert_eq!(next.headers[0].sequence, result.sequence.get());
    assert_eq!(next.next_offset, None);
}

#[test]
fn followup_head_and_total_survive_a_full_passive_prefix_and_reopen() {
    use crate::observation::{HEADER_PAGE_MAX, PendingPosition};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("prefix.db");
    let id = store().conversation_id().clone();
    let store = Session::open(id.clone(), &path).unwrap();
    store.observe_commits();
    for _ in 0..=HEADER_PAGE_MAX {
        let mut input = draft("information");
        input.kind = InboundKind::Inject;
        input.source = UserSource::Runtime;
        store.accept_inbound(input).unwrap();
    }
    let first = store.accept_inbound(queued("first")).unwrap();
    for _ in 1..HEADER_PAGE_MAX {
        store.accept_inbound(queued("later")).unwrap();
    }
    let last = store.accept_inbound(queued("last")).unwrap();
    let live = last.pending_observation.unwrap();
    assert_eq!(live.followup_total, HEADER_PAGE_MAX as u64 + 1);
    assert_eq!(live.followups.len(), HEADER_PAGE_MAX);
    assert!(
        live.head
            .iter()
            .all(|row| row.sequence < first.sequence.get())
    );
    assert_eq!(live.followups[0].sequence, first.sequence.get());
    drop(store);
    let store = Session::open(id, &path).unwrap();
    let cut = store.observation_read_cut().unwrap();
    let page = store
        .pending_header_page(
            &cut.read,
            PendingPosition::FollowupOffset(0),
            HEADER_PAGE_MAX,
        )
        .unwrap();
    assert_eq!(page.total, live.followup_total);
    assert_eq!(page.headers[0].sequence, first.sequence.get());
    let next = store
        .pending_header_page(
            &cut.read,
            PendingPosition::FollowupOffset(page.next_offset.unwrap()),
            HEADER_PAGE_MAX,
        )
        .unwrap();
    assert_eq!(next.headers[0].sequence, last.sequence.get());
    assert_eq!(next.next_offset, None);
}

#[test]
fn peer_input_falls_back_once_and_remains_delegated() {
    let store = store();
    store.initialize(&[]).unwrap();
    let mut input = draft("hello");
    input.source = UserSource::Session {
        session_id: "ses_A".into(),
        name: "A".into(),
    };
    let key = "peer:id";
    input.correlation = Some(key.into());
    assert!(store.accept_inbound(input.clone()).is_err());
    let attempt = response_start(&store, "steering");
    let first = store
        .accept_peer(input.clone(), Some(attempt.clone()))
        .unwrap();
    assert!(store.lookup_peer(key).unwrap().unwrap().steering);
    assert!(
        store
            .accept_peer(input.clone(), Some(attempt.clone()))
            .unwrap()
            .retried
    );
    crate::recovery::attach(
        &store,
        &rustx_transcript::runtime::types::SystemClock,
        &[],
        false,
    )
    .unwrap();
    let pending = store.select_pending_batch().unwrap().unwrap();
    assert!(pending.clone().for_step().is_none());
    let batch = pending.for_idle().unwrap();
    assert_eq!(batch.items.len(), 1);
    assert_eq!(batch.items[0].message.source, input.source);
    store.adopt_pending_batch(batch.watermark, None).unwrap();
    let receipt = store.lookup_peer(key).unwrap().unwrap();
    assert!(!receipt.steering);
    assert_eq!(receipt.message_id, first.message_id);
    assert!(
        store
            .accept_peer(input.clone(), Some(attempt.clone()))
            .unwrap()
            .retried
    );
    input.content = draft("changed").content;
    assert!(store.accept_peer(input, None).is_err());
    assert_eq!(store.load_pending().unwrap(), []);
}

#[test]
fn peer_answers_count_canonical_entries_but_attribute_before_window() {
    let store = store();
    store.initialize(&[]).unwrap();
    let input = store.accept_inbound(draft("hello")).unwrap();
    store.adopt_pending_batch(input.sequence, None).unwrap();
    let attempt = response_start(&store, "peer-answer");
    response_message(&store, &attempt, "superseded");
    response_message(&store, &attempt, "final");
    assert_eq!(store.peer_answers(100, 100).unwrap(), []);
    response_complete(&store, &attempt);
    let answers = store.peer_answers(100, 100).unwrap();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].author, Some(UserSource::Human));
    assert_eq!(answers[0].text, "original exact body 水");
    let clipped = store.peer_answers(1, answers[0].text.len() - 1).unwrap();
    assert_eq!(clipped[0].text, "original exact body ");
    assert!(clipped[0].truncated);
    assert_eq!(clipped[0].author, Some(UserSource::Human));
    let input = store.accept_inbound(draft("next")).unwrap();
    store.adopt_pending_batch(input.sequence, None).unwrap();
    assert_eq!(store.peer_answers(1, 100).unwrap(), []);
    assert_eq!(store.peer_answers(2, 100).unwrap(), answers);
    assert!(store.peer_answers(101, 100).is_err());
    assert!(store.peer_answers(0, 100).is_err());
}

#[test]
fn peer_steering_cannot_follow_a_successor_or_consume_human_input() {
    let store = store();
    store.initialize(&[]).unwrap();
    let previous = response_start(&store, "previous");
    response_complete(&store, &previous);
    let current = response_start(&store, "current");
    let mut peer = draft("hello");
    peer.source = UserSource::Session {
        session_id: "ses_A".into(),
        name: "A".into(),
    };
    peer.correlation = Some("peer:stale".into());
    let stale = store.accept_peer(peer.clone(), Some(previous)).unwrap();
    assert_eq!(stale.message.kind, InboundKind::QueuedMessage);
    peer.correlation = Some("peer:current".into());
    let active = store.accept_peer(peer, Some(current.clone())).unwrap();
    let batch = store
        .select_pending_batch()
        .unwrap()
        .unwrap()
        .for_step()
        .unwrap();
    assert_eq!(batch.items.len(), 1);
    assert_eq!(batch.items[0].message_id, active.message_id);
    response_complete(&store, &current);
    assert!(
        store
            .select_pending_batch()
            .unwrap()
            .unwrap()
            .for_step()
            .is_none()
    );
    let human = store.accept_inbound(draft("human")).unwrap();
    let expected = |sequence| PendingInboundRef {
        sequence,
        revision: 0,
    };
    assert_eq!(
        store.revoke_peer(&expected(human.sequence)).unwrap(),
        PendingMutationOutcome::InvalidItem
    );
    assert_eq!(
        store.remove_pending(&expected(stale.sequence)).unwrap(),
        PendingMutationOutcome::InvalidItem
    );
    assert!(matches!(
        store.revoke_peer(&expected(stale.sequence)).unwrap(),
        PendingMutationOutcome::Applied { .. }
    ));
    assert_eq!(
        store.lookup_peer("peer:stale").unwrap().unwrap().message_id,
        stale.message_id
    );
    let batch = store
        .select_pending_batch()
        .unwrap()
        .unwrap()
        .for_idle()
        .unwrap();
    assert_eq!(batch.items.len(), 1);
    assert_eq!(batch.items[0].message_id, human.message_id);
}

#[test]
fn peer_receipt_and_queue_commit_together_across_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("peer.db");
    let id = ConversationId::new("conv_129ce50d-d90b-7244-8587-63d3f10932a9");
    let store = Session::open(id.clone(), &path).unwrap();
    let mut peer = draft("keep me");
    peer.source = UserSource::Session {
        session_id: "ses_B".into(),
        name: "B".into(),
    };
    let key = "peer:ack";
    peer.correlation = Some(key.into());
    assert!(!store.peer_working().unwrap());
    store.arm_fail_next_accept_commit();
    assert!(store.accept_peer(peer.clone(), None).is_err());
    drop(store);
    let store = Session::open(id.clone(), &path).unwrap();
    assert!(store.lookup_peer(key).unwrap().is_none());
    assert!(!store.peer_working().unwrap());
    let accepted = store.accept_peer(peer.clone(), None).unwrap();
    drop(store);
    let store = Session::open(id, &path).unwrap();
    let receipt = store.lookup_peer(key).unwrap().unwrap();
    assert_eq!(receipt.message_id, accepted.message_id);
    assert!(store.peer_working().unwrap());
    assert_eq!(store.load_pending().unwrap().len(), 1);
    store
        .adopt_pending_batch(receipt.inbound_sequence, None)
        .unwrap();
    assert!(store.peer_working().unwrap());
    let attempt = response_start(&store, "cold");
    response_message(&store, &attempt, "cold-final");
    assert!(store.peer_working().unwrap());
    response_complete(&store, &attempt);
    assert!(!store.peer_working().unwrap());
    let answers = store.peer_answers(1, 100).unwrap();
    assert_eq!(answers[0].author, Some(peer.source));
    assert_eq!(store.lookup_peer(key).unwrap(), Some(receipt));
}

#[test]
fn deferred_peer_descriptor_preserves_origin_on_reopen() {
    use crate::observation::transcript::{ViewMessageDescriptor, ViewPeer};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("deferred-peer.db");
    let id = store().conversation_id().clone();
    let store = Session::open(id.clone(), &path).unwrap();
    store.observe_commits();
    let mut input = draft(&"untrusted".repeat(8192));
    input.source = UserSource::Session {
        session_id: "ses_A".into(),
        name: "rustX / Kernel review".into(),
    };
    input.correlation = Some("peer:deferred".into());
    let accepted = store.accept_peer(input, None).unwrap();
    let adopted = store.adopt_pending_batch(accepted.sequence, None).unwrap();
    let header = &adopted.canonical_receipts[0]
        .observation
        .as_ref()
        .unwrap()
        .head[0];
    let live = ViewMessageDescriptor::from_header(header).unwrap();
    assert_eq!(live.source_label.as_deref(), Some("session"));
    assert_eq!(
        live.peer,
        Some(ViewPeer {
            session_id: "ses_A".into(),
            name: "rustX / Kernel review".into(),
        })
    );
    drop(store);
    let reopened = Session::open(id, &path).unwrap();
    let cut = reopened.observation_read_cut().unwrap();
    let replay = reopened.message_header_page(&cut, None, 8).unwrap();
    assert!(replay.headers[0].deferred);
    let replayed = ViewMessageDescriptor::from_header(&replay.headers[0]).unwrap();
    assert_eq!(replayed, live);
}

fn job_receipt(index: usize, failure: bool) -> crate::InboundDraft {
    let mut receipt = draft(&format!(
        "Job {} (bash) settled: {}\n\nResult:\nCommand: cmd\nOutput:\n{}",
        1000 + index,
        if failure { "failed" } else { "succeeded" },
        "x".repeat(1800)
    ));
    receipt.source = UserSource::Runtime;
    receipt.kind = if failure {
        InboundKind::Actionable
    } else {
        InboundKind::RequiredResult
    };
    receipt.correlation = Some(format!("background-terminal:exec_{index}"));
    receipt
}

#[test]
fn job_batch_preserves_queue_boundaries_and_prioritizes_failed_output() {
    let store = store();
    for index in 0..5 {
        store
            .accept_inbound(job_receipt(index, index == 4))
            .unwrap();
    }
    store.accept_inbound(queued("independent")).unwrap();
    store.accept_inbound(job_receipt(6, false)).unwrap();
    let select = || {
        store
            .select_pending_batch()
            .unwrap()
            .unwrap()
            .for_idle()
            .unwrap()
    };
    let batch = select();
    assert_eq!(batch.items.len(), 5);
    let bodies: Vec<_> = batch
        .items
        .iter()
        .map(|row| {
            let rustx_transcript::message::types::UserContentBlock::Text(block) =
                &row.message.content[0]
            else {
                panic!()
            };
            block.text.as_str()
        })
        .collect();
    assert_eq!(bodies.iter().filter(|s| s.contains("Output:\n")).count(), 4);
    assert!(bodies[3].contains("job_output({job_id:\"1003\"})"));
    assert!(bodies[4].contains("Output:\n"));
    let writer = store.clone();
    let (adopted, _) = store
        .write_batch(move |tx| writer.adopt_pending_tx(tx, batch.watermark, None, true))
        .unwrap();
    assert_eq!(adopted.items[3].message, batch.items[3].message);
    assert!(store.accept_inbound(job_receipt(3, false)).unwrap().retried);
    let mut conflict = job_receipt(3, false);
    conflict.content = draft("different").content;
    assert!(store.accept_inbound(conflict).is_err());
    assert_eq!(select().items.len(), 1);
    assert_eq!(select().items[0].message.source, UserSource::Human);
}

#[test]
fn job_wake_limit_survives_reopen_and_human_input_resets_it() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("jobs.db");
    let open = || {
        Session::open(
            ConversationId::new("conv_129ce50d-d90b-7244-8587-63d3f10932a9"),
            &path,
        )
        .unwrap()
    };
    {
        let store = open();
        for index in 0..8 {
            let accepted = store.accept_inbound(job_receipt(index, false)).unwrap();
            assert_eq!(accepted.message.kind, InboundKind::QueuedMessage);
            if index == 7 {
                store.accept_inbound(job_receipt(10, false)).unwrap();
            }
            let adopted = store.adopt_pending_batch(accepted.sequence, None).unwrap();
            assert_eq!(adopted.items.len(), 1);
        }
    }
    let store = open();
    let deferred = store.accept_inbound(job_receipt(8, true)).unwrap();
    assert_eq!(deferred.message.kind, InboundKind::Inject);
    assert!(
        store
            .select_pending_batch()
            .unwrap()
            .unwrap()
            .for_idle()
            .is_none()
    );
    let human = store.accept_inbound(draft("continue")).unwrap();
    let writer = store.clone();
    let (adopted, _) = store
        .write_batch(move |tx| writer.adopt_pending_tx(tx, human.sequence, None, true))
        .unwrap();
    assert_eq!(adopted.items.len(), 3);
    assert_eq!(
        store
            .accept_inbound(job_receipt(9, false))
            .unwrap()
            .message
            .kind,
        InboundKind::QueuedMessage
    );
}

#[test]
fn dispatch_reads_the_same_lane_as_adoption_without_materializing_pending_bodies() {
    for kind in [
        InboundKind::Message,
        InboundKind::QueuedMessage,
        InboundKind::Inject,
        InboundKind::RequiredResult,
    ] {
        let store = store();
        store.initialize(&[]).unwrap();
        let mut input = draft("payload");
        if matches!(kind, InboundKind::Inject | InboundKind::RequiredResult) {
            input.source = UserSource::Runtime;
        }
        input.kind = kind;
        let accepted = store.accept_inbound(input).unwrap();
        let idle = store
            .select_pending_batch()
            .unwrap()
            .and_then(crate::PendingBatch::for_idle)
            .is_some();
        let cut = store.conversation_read_cut().unwrap();
        let work = store.dispatch_state(None).unwrap();
        assert_eq!(work.admission.inbox, idle);
        assert_eq!(store.has_runnable_input().unwrap(), idle);
        assert_eq!(work.received, cut.pending_through);
        store.stop_admission().unwrap();
        assert!(store.dispatch_state(None).unwrap().admission.stopped);
        store.adopt_pending_batch(accepted.sequence, None).unwrap();
        assert!(!store.dispatch_state(None).unwrap().admission.inbox);
    }
}

#[test]
fn a_failed_queued_attempt_pauses_only_the_input_it_saw_across_reopen() {
    use rustx_events::types::RuntimeEvent;
    for (arrival, user_stop) in [(false, false), (true, false), (false, true)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("admission.sqlite");
        let id = ConversationId::generate();
        let store = Session::open(id.clone(), &path).unwrap();
        store.initialize(&[]).unwrap();
        let queued = store
            .accept_inbound(crate::InboundDraft {
                kind: InboundKind::QueuedMessage,
                ..draft("follow-up")
            })
            .unwrap();
        let attempt = AttemptId::for_conversation(&id, 0);
        let fact = |key, event| envelope(&id, key, Some(attempt.clone()), event);
        if arrival {
            store.accept_inbound(draft("new input")).unwrap();
        }
        if user_stop {
            store.stop_admission().unwrap();
        }
        store
            .settle_model_admission(
                fact(
                    "attempt",
                    RuntimeEvent::AttemptStarted {
                        attempt_id: attempt.clone(),
                    },
                ),
                None,
                fact(
                    "terminal",
                    RuntimeEvent::AttemptTimedOut {
                        attempt_id: attempt.clone(),
                    },
                ),
                queued.sequence.get(),
            )
            .unwrap();
        let before = store.dispatch_state(None).unwrap();
        drop(store);
        let store = Session::open(id, &path).unwrap();
        let after = store.dispatch_state(None).unwrap();
        assert!(after.task.is_none());
        assert_eq!(before.admission, after.admission);
        assert!(after.admission.inbox);
        assert_eq!(after.admission.stopped, !arrival);
        store
            .edit_pending(
                &PendingInboundRef {
                    sequence: queued.sequence,
                    revision: 0,
                },
                "changed",
            )
            .unwrap();
        assert_eq!(
            store.dispatch_state(None).unwrap().admission.stopped,
            user_stop
        );
        store.accept_inbound(draft("continue")).unwrap();
        assert!(!store.dispatch_state(None).unwrap().admission.stopped);
    }
}

#[test]
fn direct_arrivals_cannot_replace_an_occupied_task_after_restart() {
    for (detached, cancelled) in [(true, false), (false, false), (false, true)] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("occupied.db");
        let id = ConversationId::generate();
        let open = || Session::open(id.clone(), &path).unwrap();
        let store = open();
        if detached {
            let input = store.accept_inbound(draft("first")).unwrap();
            store.adopt_pending_batch(input.sequence, None).unwrap();
        } else {
            assert!(matches!(
                store
                    .accept_and_start_attempt(draft("first"), false)
                    .unwrap(),
                Submitted::Started(..)
            ));
        }
        if cancelled {
            store.stop_admission().unwrap();
        }
        let original = store.dispatch_state(None).unwrap().task.unwrap();
        assert_eq!(original.attempt.is_none(), detached);
        assert_eq!(original.cancelled, cancelled);
        let arrive = |store: Session, count| {
            let Submitted::Accepted(receipt) = store
                .accept_and_start_attempt(draft("next"), false)
                .unwrap()
            else {
                panic!("replaced foreground task")
            };
            assert!(receipt.transcript_cursor.is_none());
            let dispatch = store.dispatch_state(None).unwrap();
            assert_eq!(dispatch.task.as_ref(), Some(&original));
            assert!(dispatch.admission.inbox);
            assert_eq!(store.load_pending().unwrap().len(), count);
        };
        arrive(store, 1);
        arrive(open(), 2);
        assert_eq!(open().dispatch_state(None).unwrap().task, Some(original));
    }
}

#[test]
fn direct_fleet_arrivals_wait_for_new_human_input_after_stop() {
    let store = store();
    store.observe_commits();
    store.stop_admission().unwrap();
    for n in 1..=2 {
        let mut input = draft("team");
        input.source = UserSource::Fleet;
        input.correlation = Some(format!("fleet:team:run:post:{n}"));
        let Submitted::Accepted(receipt) = store.accept_and_start_fleet(input, false).unwrap()
        else {
            panic!("only a new human message can lift the pause")
        };
        assert!(receipt.transcript_cursor.is_none());
        assert_eq!(receipt.pending_observation.unwrap().total, n);
        assert!(store.verified_pending_fleet(&receipt.message_id).unwrap());
        assert!(store.admission_stopped().unwrap());
        assert!(store.dispatch_state(None).unwrap().task.is_none());
    }
    let Submitted::Started(_, start) = store
        .accept_and_start_attempt(draft("resume"), false)
        .unwrap()
    else {
        panic!("human input resumes admission")
    };
    assert_eq!(start.ready.input.len(), 3);
    assert!(!store.admission_stopped().unwrap());
    assert_eq!(store.load_pending().unwrap(), []);
}

#[test]
fn a_direct_retry_of_queued_human_input_does_not_resume_a_stopped_conversation() {
    let store = store();
    let mut original = draft("before stop");
    original.correlation = Some("app-server:before-stop".into());
    let first = store.accept_inbound(original.clone()).unwrap();
    store.stop_admission().unwrap();
    let Submitted::Accepted(receipt) = store.accept_and_start_attempt(original, false).unwrap()
    else {
        panic!("retry adopted the paused input")
    };
    assert!(receipt.retried);
    assert_eq!(receipt.sequence, first.sequence);
    assert!(store.admission_stopped().unwrap());
    assert_eq!(store.load_pending().unwrap().len(), 1);
    assert!(store.dispatch_state(None).unwrap().task.is_none());
}

#[test]
fn a_new_runtime_message_releases_a_failed_preparation_hold() {
    let store = store();
    let id = store.conversation_id();
    let queued = store.accept_inbound(queued("follow-up")).unwrap();
    let attempt = AttemptId::for_conversation(id, 0);
    let fact = |key, event| envelope(id, key, Some(attempt.clone()), event);
    store
        .settle_model_admission(
            fact(
                "attempt",
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ),
            None,
            fact(
                "terminal",
                RuntimeEvent::AttemptTimedOut {
                    attempt_id: attempt.clone(),
                },
            ),
            queued.sequence.get(),
        )
        .unwrap();
    assert!(store.dispatch_state(None).unwrap().admission.stopped);
    let mut input = draft("arrival");
    input.source = UserSource::Runtime;
    let Submitted::Started(receipt, start) = store.accept_and_start_attempt(input, false).unwrap()
    else {
        panic!("new input must release the preparation hold")
    };
    assert_eq!(start.ready.input, vec![receipt.message_id]);
    assert!(!store.dispatch_state(None).unwrap().admission.stopped);
    assert_eq!(store.load_pending().unwrap()[0].sequence, queued.sequence);
}

#[test]
fn direct_adoption_never_publishes_a_queued_message_or_reuses_an_explicit_id() {
    for correlated in [false, true] {
        let store = store();
        store.observe_commits();
        let mut input = draft("hello");
        let id = rustx_identity::MessageId::new("explicit");
        input.message_id = Some(id.clone());
        input.correlation = correlated.then(|| "app-server:explicit".into());
        crate::sqlite::query_work::capture(&store.lock().unwrap());
        let Submitted::Started(receipt, start) = store
            .accept_and_start_attempt(input.clone(), false)
            .unwrap()
        else {
            panic!("direct input starts an attempt")
        };
        let sql = crate::sqlite::query_work::finish(&store.lock().unwrap());
        assert!(!sql.contains_key(crate::sqlite::reading::CUT_SQL));
        let transitions = sql
            .iter()
            .filter(|(sql, _)| sql.starts_with("UPDATE conversations SET"))
            .map(|(_, work)| work.calls)
            .sum::<usize>();
        assert_eq!(
            transitions, 1,
            "adoption, attempt and first turn publish together"
        );
        assert_eq!(receipt.message_id, id);
        assert!(start.adopted.items[0].transcript_cursor.is_some());
        let pending = start.adopted.pending_observation.unwrap();
        assert_eq!(pending.total, 0);
        assert_eq!(pending.adopted_count, Some(1));
        assert!(pending.head.is_empty() && pending.selected.is_none());
        if correlated {
            input.content = draft("conflict").content;
            assert!(matches!(
                store.accept_and_start_attempt(input.clone(), false),
                Err(StoreError::CorrelationConflict { .. })
            ));
            input.correlation = Some("app-server:second".into());
        }
        assert!(
            matches!(store.accept_and_start_attempt(input, false), Err(StoreError::DuplicateMessageId(other)) if other == id)
        );
        assert!(store.lookup_inbound("app-server:second").unwrap().is_none());
        assert_eq!(store.load_pending().unwrap(), []);
        assert_eq!(store.load_canonical().unwrap().len(), 1);
        assert_eq!(
            store.dispatch_state(None).unwrap().received,
            receipt.inbound_sequence.get()
        );
    }
}

#[test]
fn a_raw_adoption_cannot_consume_pending_input() {
    let store = store();
    for pending in [false, true] {
        if pending {
            store.accept_inbound(draft("queued")).unwrap();
        }
        let event = envelope(
            store.conversation_id(),
            "raw",
            None,
            RuntimeEvent::InboundTurnAdopted {
                message_ids: vec![rustx_identity::MessageId::new("unknown")],
            },
        );
        assert!(matches!(
            store.commit_fact(event, None),
            Err(StoreError::InvalidReference(_))
        ));
        assert_eq!(store.read_events(None, 32).unwrap().events, []);
        assert_eq!(store.load_pending().unwrap().len(), usize::from(pending));
        assert!(store.dispatch_state(None).unwrap().task.is_none());
    }
}

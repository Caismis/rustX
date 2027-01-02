use super::*;
use crate::scheduler::{
    DispatchFailure, ScheduleCommand, ScheduleCommandAuthority, ScheduleCommandResult,
    ScheduleContext, ScheduleCreate, ScheduleId, ScheduleMutation, ScheduleStatus,
    ScheduleTriggerId, ScheduleValue, SchedulerStore, SessionTarget,
};

use rustx_identity::{ConversationId, SessionId, SessionNodeId};
use rustx_transcript::runtime::types::RuntimeClock;
use std::sync::Mutex;
#[derive(Debug)]
struct Clock(Mutex<DateTime<Utc>>);
impl Clock {
    fn new() -> Self {
        Self(Mutex::new(
            DateTime::parse_from_rfc3339("2026-10-23T10:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        ))
    }
    fn add(&self, seconds: i64) {
        let mut at = self.0.lock().unwrap();
        *at += Duration::seconds(seconds);
    }
}
impl RuntimeClock for Clock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}
fn fixture() -> (Session, ScheduleBinding, Clock) {
    let id = ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    (
        Session::in_memory(id.clone()).unwrap(),
        ScheduleBinding {
            session_id: SessionId::new("ses_36524fd8-f674-7fc2-8125-06d01fee0e18"),
            node_id: SessionNodeId::new("node_36524fd8-f674-7fc2-8125-06d01fee0e18"),
            conversation_id: id,
        },
        Clock::new(),
    )
}
fn context(binding: &ScheduleBinding) -> ScheduleContext {
    ScheduleContext {
        binding: binding.clone(),
        settings: serde_json::json!({"cwd":"/original"}),
        workspace_id: None,
    }
}
fn product() -> SchedulerStore {
    SchedulerStore::open(std::path::Path::new(":memory:")).unwrap()
}
fn create(key: &str, target: SessionTarget) -> ScheduleCommand {
    ScheduleCommand {
        command_id: key.into(),
        mutation: ScheduleMutation::Create(ScheduleCreate {
            title: key.into(),
            target,
            rrule: "DTSTART:20261023T100100Z\nRRULE:FREQ=MINUTELY".into(),
            prompt: Some("check result".into()),
            workflow_id: None,
            workflow_arguments: None,
        }),
    }
}
fn edit(key: &str, value: &ScheduleValue, mut patch: serde_json::Value) -> ScheduleCommand {
    patch["id"] = serde_json::json!(value.id);
    patch["revision"] = serde_json::json!(value.revision);
    if patch.get("action").is_none() {
        patch["action"] = serde_json::json!("update");
    }
    ScheduleCommand {
        command_id: key.into(),
        mutation: ScheduleMutation::Edit(serde_json::from_value(patch).unwrap()),
    }
}
fn run(
    store: &SchedulerStore,
    context: &ScheduleContext,
    clock: &Clock,
    command: &ScheduleCommand,
) -> ScheduleCommandResult {
    store
        .command(
            context,
            command,
            clock,
            &ScheduleCommandAuthority::RuntimeControl,
            None,
            None,
        )
        .unwrap()
}
fn applied(result: ScheduleCommandResult) -> ScheduleValue {
    let ScheduleCommandResult::Applied { receipt } = result else {
        panic!("{result:?}")
    };
    *receipt
}
fn schedule(
    store: &SchedulerStore,
    binding: &ScheduleBinding,
    clock: &Clock,
    target: SessionTarget,
) -> ScheduleValue {
    applied(run(store, &context(binding), clock, &create("one", target)))
}
#[test]
fn native_admission_is_atomic_and_a_retry_checks_the_entire_claim() {
    let (store, binding, clock) = fixture();
    let root = product();
    let created = schedule(&root, &binding, &clock, SessionTarget::ThisSession);
    assert!(root.claim_due(clock.now(), || false).unwrap().is_none());
    clock.add(60);
    let mut claim = root.claim_due(clock.now(), || false).unwrap().unwrap();
    assert!(
        root.get(&created.id)
            .unwrap()
            .unwrap()
            .last_delivery
            .is_none()
    );
    let before = store.schedule_summary().unwrap();
    store
        .fail_accept_remaining
        .store(1, std::sync::atomic::Ordering::SeqCst);
    assert!(
        store
            .admit_scheduled_target(&binding, &claim, &clock)
            .is_err()
    );
    assert_eq!(store.schedule_summary().unwrap(), before);
    assert_eq!(store.load_pending().unwrap(), []);
    assert!(
        store
            .scheduled_delivery(&binding, &claim)
            .unwrap()
            .is_none()
    );
    let ScheduleAdmission::Admitted { receipt, inbound } = store
        .admit_scheduled_target(&binding, &claim, &clock)
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(inbound.sequence.get(), 1);
    assert_eq!(inbound.message.source, UserSource::Runtime);
    assert_eq!(
        inbound.message.kind,
        rustx_transcript::message::types::InboundKind::QueuedMessage
    );
    let batch = store.select_pending_batch().unwrap().unwrap();
    assert!(batch.clone().for_step().is_none());
    let queued = batch.for_idle().unwrap();
    assert_eq!(queued.items.len(), 1);
    let delivery = queued.items[0].delivery.as_ref().unwrap();
    assert_eq!(delivery.trigger, ProducerTrigger::ScheduledPrompt);
    assert_eq!(delivery.correlation, Some(claim.trigger.correlation()));
    assert_eq!(store.load_canonical().unwrap(), []);
    assert!(
        matches!(store.admit_scheduled_target(&binding,&claim,&clock).unwrap(),ScheduleAdmission::Confirmed{receipt:saved} if saved==receipt)
    );
    assert_eq!(
        store.schedule_summary().unwrap().ready,
        vec![claim.trigger.clone()]
    );
    let mut fake = receipt.clone();
    fake.binding.session_id = SessionId::generate();
    assert!(root.acknowledge(&fake, clock.now()).is_err());
    root.acknowledge(&receipt, clock.now()).unwrap();
    let delivered = root.get(&created.id).unwrap().unwrap();
    assert_eq!(delivered.last_delivery.unwrap().delivered_at, clock.now());
    let original = claim.clone();
    claim.payload = SchedulePayload::Prompt {
        prompt: "changed".into(),
    };
    assert!(
        store
            .admit_scheduled_target(&binding, &claim, &clock)
            .is_err()
    );
    assert!(store.scheduled_delivery(&binding, &claim).is_err());
    let claim = original;
    assert_eq!(store.load_pending().unwrap().len(), 1);
    store.adopt_pending_batch(inbound.sequence, None).unwrap();
    assert_eq!(store.schedule_summary().unwrap().pending, []);
    assert_eq!(store.load_canonical().unwrap().len(), 1);
    assert_eq!(
        store
            .scheduled_delivery(&binding, &claim)
            .unwrap()
            .unwrap()
            .1,
        DeliveryState::Running
    );
}

#[test]
fn scheduled_prompt_waits_for_the_adopting_attempts_own_terminal() {
    use crate::sqlite::test_support::envelope;
    use rustx_events::types::RuntimeEvent;
    use rustx_identity::AttemptId;

    let (store, binding, clock) = fixture();
    let root = product();
    schedule(&root, &binding, &clock, SessionTarget::ThisSession);
    clock.add(60);
    let claim = root.claim_due(clock.now(), || false).unwrap().unwrap();
    let ScheduleAdmission::Admitted { inbound, .. } = store
        .admit_scheduled_target(&binding, &claim, &clock)
        .unwrap()
    else {
        panic!()
    };
    let owner = AttemptId::new("scheduled-owner");
    let other = AttemptId::new("other");
    let event = |key: &str, attempt: &AttemptId, start: bool| {
        let attempt_id = attempt.clone();
        let event = if start {
            RuntimeEvent::AttemptStarted { attempt_id }
        } else {
            RuntimeEvent::AttemptTimedOut { attempt_id }
        };
        store
            .append_fixture_event(envelope(
                &binding.conversation_id,
                key,
                Some(attempt.clone()),
                event,
            ))
            .unwrap();
    };
    let state = || {
        store
            .scheduled_delivery(&binding, &claim)
            .unwrap()
            .unwrap()
            .1
    };
    event("other-start", &other, true);
    let active = store
        .adopt_pending_batch(inbound.sequence, Some(other.clone()))
        .unwrap();
    assert_eq!(active.items, []);
    assert_eq!(state(), DeliveryState::Ready);
    event("other-end", &other, false);
    assert_eq!(state(), DeliveryState::Ready);
    let idle = store.adopt_pending_batch(inbound.sequence, None).unwrap();
    assert_eq!(idle.items.len(), 1);
    event("owner-start", &owner, true);
    assert_eq!(state(), DeliveryState::Running);
    event("foreign-end", &AttemptId::new("foreign"), false);
    assert_eq!(state(), DeliveryState::Running);
    event("owner-end", &owner, false);
    assert_eq!(state(), DeliveryState::Finished);
    event("later-start", &AttemptId::new("later"), true);
    assert_eq!(state(), DeliveryState::Finished);
}

#[test]
fn both_fixed_targets_coalesce_until_native_completion_and_new_is_independent() {
    for target in [
        SessionTarget::ThisSession,
        SessionTarget::NewOnce,
        SessionTarget::New,
    ] {
        let (store, mut binding, clock) = fixture();
        let root = product();
        let created = schedule(&root, &binding, &clock, target);
        clock.add(60);
        let first = root.claim_due(clock.now(), || false).unwrap().unwrap();
        binding.session_id = first.target_session_id.clone();
        if target != SessionTarget::New {
            assert_eq!(created.target.session_id(), Some(&binding.session_id));
        }
        let ScheduleAdmission::Admitted { receipt, .. } = store
            .admit_scheduled_target(&binding, &first, &clock)
            .unwrap()
        else {
            panic!()
        };
        clock.add(60 * 60 * 24 * 14 + 10);
        assert!(root.claim_due(clock.now(), || false).unwrap().is_none());
        root.acknowledge(&receipt, clock.now()).unwrap();
        if target != SessionTarget::New {
            assert!(root.claim_due(clock.now(), || false).unwrap().is_none());
            root.record_dispatch(&first, Ok(DeliveryState::Finished), clock.now())
                .unwrap();
        }
        let second = root.claim_due(clock.now(), || false).unwrap().unwrap();
        assert_eq!(
            first.target_session_id == second.target_session_id,
            target != SessionTarget::New
        );
        assert_eq!(
            second.trigger.occurrence_utc,
            clock.now() - Duration::seconds(10)
        );
        assert_eq!(
            root.get(&created.id).unwrap().unwrap().scheduled_at,
            Some(clock.now() + Duration::seconds(50))
        );
    }
}
#[test]
fn pause_wins_before_claim_and_later_edits_and_deletion_cannot_move_or_erase_work() {
    let (store, binding, clock) = fixture();
    let root = product();
    let original = schedule(&root, &binding, &clock, SessionTarget::ThisSession);
    let mut other = context(&binding);
    other.settings = serde_json::json!({"cwd":"/other"});
    other.binding.session_id = SessionId::generate();
    clock.add(60);
    let paused = applied(run(
        &root,
        &other,
        &clock,
        &edit("pause", &original, serde_json::json!({"active":false})),
    ));
    assert_eq!(paused.status, ScheduleStatus::Paused);
    assert!(paused.scheduled_at.is_none() && paused.scheduled_at_local.is_none());
    assert!(root.claim_due(clock.now(), || false).unwrap().is_none());
    clock.add(300);
    let resumed = applied(run(
        &root,
        &other,
        &clock,
        &edit("resume", &paused, serde_json::json!({"active":true})),
    ));
    let frozen = root.claim_due(clock.now(), || false).unwrap().unwrap();
    assert_eq!(frozen.context, context(&binding));
    assert_eq!(frozen.trigger.occurrence_utc, clock.now());
    let current = root.get(&original.id).unwrap().unwrap();
    let stale = edit("stale", &resumed, serde_json::json!({"action":"delete"}));
    assert!(matches!(
        run(&root, &other, &clock, &stale),
        ScheduleCommandResult::Conflict { current: reported } if *reported == current
    ));
    let moved = applied(run(
        &root,
        &other,
        &clock,
        &edit(
            "move",
            &current,
            serde_json::json!({"target":"this_session","prompt":"moved"}),
        ),
    ));
    assert_eq!(moved.target.session_id(), Some(&other.binding.session_id));
    let delete = edit("delete", &moved, serde_json::json!({"action":"delete"}));
    assert!(matches!(
        run(&root, &other, &clock, &delete),
        ScheduleCommandResult::Deleted { .. }
    ));
    assert!(matches!(
        run(&root, &other, &clock, &stale),
        ScheduleCommandResult::NotFound
    ));
    assert_eq!(
        root.dispatches("", 1).unwrap(),
        vec![(frozen.clone(), None)]
    );
    let ScheduleAdmission::Admitted { receipt, .. } = store
        .admit_scheduled_target(&binding, &frozen, &clock)
        .unwrap()
    else {
        panic!()
    };
    root.acknowledge(&receipt, clock.now()).unwrap();
    assert!(root.get(&original.id).unwrap().is_none());
    root.record_dispatch(&frozen, Ok(DeliveryState::Finished), clock.now())
        .unwrap();
    assert_eq!(root.dispatches("", 1).unwrap(), []);
}
#[test]
fn delivery_errors_follow_the_claim_and_clear_on_reconciliation() {
    let (store, binding, clock) = fixture();
    let root = product();
    let definition = schedule(&root, &binding, &clock, SessionTarget::ThisSession);
    clock.add(60);
    let claim = root.claim_due(clock.now(), || false).unwrap().unwrap();
    let value = || root.get(&definition.id).unwrap().unwrap();
    assert!(
        root.record_dispatch(
            &claim,
            Err(DispatchFailure::Retry("unavailable".into())),
            clock.now()
        )
        .unwrap()
    );
    assert_eq!(value().last_error.unwrap().code, "admission_failed");
    let updated = applied(run(
        &root,
        &context(&binding),
        &clock,
        &edit(
            "retime",
            &value(),
            serde_json::json!({"rrule":"DTSTART:20261023T100200Z\nRRULE:FREQ=HOURLY"}),
        ),
    ));
    assert_eq!(updated.last_error.unwrap().code, "admission_failed");
    assert!(value().last_delivery.is_none());
    assert!(
        !root
            .record_dispatch(
                &claim,
                Err(DispatchFailure::Retry("unavailable".into())),
                clock.now()
            )
            .unwrap()
    );
    let ScheduleAdmission::Admitted { receipt, .. } = store
        .admit_scheduled_target(&binding, &claim, &clock)
        .unwrap()
    else {
        panic!()
    };
    root.acknowledge(&receipt, clock.now()).unwrap();
    let confirmed = value();
    assert!(confirmed.last_error.is_none());
    assert!(
        root.record_dispatch(
            &claim,
            Err(DispatchFailure::Retry("activation unavailable".into())),
            clock.now()
        )
        .unwrap()
    );
    assert_eq!(value().last_error.unwrap().code, "delivery_failed");
    assert_eq!(value().last_delivery, confirmed.last_delivery);
    assert!(
        root.record_dispatch(&claim, Ok(DeliveryState::Running), clock.now())
            .unwrap()
    );
    assert!(value().last_error.is_none());
    assert_eq!(
        root.dispatches("", 1).unwrap(),
        vec![(claim, Some(receipt))]
    );
}

#[test]
fn lost_native_receipt_pauses_the_definition_without_replaying_or_blocking_repair() {
    let (store, binding, clock) = fixture();
    let root = product();
    let created = schedule(&root, &binding, &clock, SessionTarget::ThisSession);
    clock.add(60);
    let claim = root.claim_due(clock.now(), || false).unwrap().unwrap();
    let ScheduleAdmission::Admitted { receipt, .. } = store
        .admit_scheduled_target(&binding, &claim, &clock)
        .unwrap()
    else {
        panic!()
    };
    root.acknowledge(&receipt, clock.now()).unwrap();
    assert!(root.has_dispatches().unwrap());
    root.record_dispatch(
        &claim,
        Err(DispatchFailure::Permanent("missing receipt".into())),
        clock.now(),
    )
    .unwrap();
    let paused = root.get(&created.id).unwrap().unwrap();
    assert_eq!(paused.status, ScheduleStatus::Paused);
    assert_eq!(paused.last_error.as_ref().unwrap().code, "delivery_failed");
    assert!(!root.has_dispatches().unwrap());
    clock.add(60);
    assert!(root.claim_due(clock.now(), || false).unwrap().is_none());
    applied(run(
        &root,
        &context(&binding),
        &clock,
        &edit(
            "repair",
            &paused,
            serde_json::json!({"target":"new_once", "active":true}),
        ),
    ));
    let next = root.claim_due(clock.now(), || false).unwrap().unwrap();
    assert_ne!(next.target_session_id, claim.target_session_id);
    assert!(next.trigger.occurrence_utc > claim.trigger.occurrence_utc);
}

#[test]
fn deleted_new_once_target_must_be_explicitly_reset() {
    let (_, binding, clock) = fixture();
    let root = product();
    let original = schedule(&root, &binding, &clock, SessionTarget::NewOnce);
    let reserved = original.target.session_id().unwrap();
    assert!(
        !root
            .target_deleted(&binding.session_id, clock.now())
            .unwrap()
    );
    assert!(root.target_deleted(reserved, clock.now()).unwrap());
    let paused = root.get(&original.id).unwrap().unwrap();
    assert_eq!(paused.status, ScheduleStatus::Paused);
    assert_eq!(paused.last_error.as_ref().unwrap().code, "missing_target");
    let update = |patch| {
        run(
            &root,
            &context(&binding),
            &clock,
            &edit("resume", &paused, patch),
        )
    };
    assert!(matches!(
        update(serde_json::json!({"active":true})),
        ScheduleCommandResult::Invalid { .. }
    ));
    let reset = applied(update(
        serde_json::json!({"active":true,"target":"new_once"}),
    ));
    assert_ne!(reset.target.session_id(), Some(reserved));
    assert!(reset.last_error.is_none());
}
#[test]
fn deleting_a_fixed_target_after_the_final_claim_reports_missing_target() {
    let (_, binding, clock) = fixture();
    let root = product();
    let original = schedule(&root, &binding, &clock, SessionTarget::NewOnce);
    let once = applied(run(
        &root,
        &context(&binding),
        &clock,
        &edit(
            "once",
            &original,
            serde_json::json!({"rrule":"DTSTART:20261023T100100Z\nRRULE:FREQ=DAILY;COUNT=1"}),
        ),
    ));
    clock.add(60);
    let claim = root.claim_due(clock.now(), || false).unwrap().unwrap();
    assert!(
        root.target_deleted(&claim.target_session_id, clock.now())
            .unwrap()
    );
    let paused = root.get(&once.id).unwrap().unwrap();
    assert_eq!(paused.status, ScheduleStatus::Paused);
    assert!(paused.scheduled_at.is_none());
    assert_eq!(paused.last_error.unwrap().code, "missing_target");
    assert_eq!(root.dispatches("", 1).unwrap(), []);
}

#[test]
fn invalid_patches_and_exhausted_oneshots_leave_the_definition_unchanged() {
    let (_, binding, clock) = fixture();
    let root = product();
    let original = schedule(&root, &binding, &clock, SessionTarget::New);
    for patch in [
        serde_json::json!({}),
        serde_json::json!({"title":" "}),
        serde_json::json!({"prompt":" "}),
        serde_json::json!({"action":"delete","active":false}),
        serde_json::json!({"prompt":"text","workflow_id":"other"}),
        serde_json::json!({"workflow_arguments":null}),
        serde_json::json!({"rrule":"DTSTART:20261023T100000Z\nRRULE:FREQ=DAILY;COUNT=1"}),
    ] {
        let command = edit("invalid", &original, patch);
        assert!(matches!(
            run(&root, &context(&binding), &clock, &command),
            ScheduleCommandResult::Invalid { .. }
        ));
    }
    assert_eq!(root.get(&original.id).unwrap().unwrap(), original);
    let one = applied(run(
        &root,
        &context(&binding),
        &clock,
        &edit(
            "once",
            &original,
            serde_json::json!({"rrule":"DTSTART:20261023T100100Z\nRRULE:FREQ=DAILY;COUNT=1"}),
        ),
    ));
    clock.add(60);
    root.claim_due(clock.now(), || false).unwrap().unwrap();
    let ended = root.get(&one.id).unwrap().unwrap();
    assert_eq!(ended.status, ScheduleStatus::Ended);
    assert!(ended.scheduled_at.is_none());
    assert!(
        matches!(run(&root,&context(&binding),&clock,&edit("resume",&ended,serde_json::json!({"active":true}))),ScheduleCommandResult::Invalid{reason} if reason=="no_future_trigger")
    );
}
#[test]
fn command_identity_is_bound_to_the_request_and_attempt_without_a_quota_or_list_cap() {
    let (_, binding, clock) = fixture();
    let root = product();
    let context = context(&binding);
    let human = |attempt| ScheduleCommandAuthority::HumanRequest {
        message_id: rustx_identity::MessageId::new("message"),
        original_attempt_id: rustx_identity::AttemptId::new(attempt),
    };
    let execute = |command: &ScheduleCommand, authority| {
        root.command(&context, command, &clock, &authority, None, None)
            .unwrap()
    };
    let original = create("0", SessionTarget::NewOnce);
    let first = applied(execute(&original, human("one")));
    for index in 1..502 {
        applied(execute(
            &create(&index.to_string(), SessionTarget::NewOnce),
            human("one"),
        ));
    }
    clock.add(90);
    assert_eq!(applied(execute(&original, human("one"))), first);
    assert!(matches!(
        execute(&create("0", SessionTarget::New), human("one")),
        ScheduleCommandResult::Invalid { .. }
    ));
    assert!(matches!(
        execute(&create("next", SessionTarget::New), human("other")),
        ScheduleCommandResult::Invalid { .. }
    ));
    let pause = edit("pause", &first, serde_json::json!({"active":false}));
    let paused = applied(execute(&pause, human("one")));
    let page = root.list(None, 0, 502, None, None).unwrap();
    assert_eq!(page.shown, 502);
    assert_eq!(page.items.last(), Some(&paused));
    assert_eq!(
        root.list(Some(true), 500, 100, None, None).unwrap().shown,
        1
    );
    assert_eq!(
        root.list(Some(false), 0, 100, None, None).unwrap().items,
        vec![paused]
    );
    assert!(product().get(&first.id).unwrap().is_none());
}
#[test]
fn reserved_native_provenance_cannot_be_spoofed_by_ordinary_producers() {
    let (store, _, clock) = fixture();
    let trigger = ScheduleTriggerId {
        schedule_id: ScheduleId("one".into()),
        admission_revision: 1,
        occurrence_utc: clock.now(),
    };
    let mut draft = crate::sqlite::test_support::draft("fake");
    draft.correlation = Some(trigger.correlation());
    assert!(store.accept_inbound(draft).is_err());
    let mut draft = crate::sqlite::test_support::draft("fake");
    draft.message_id = Some(trigger.message_id());
    assert!(store.accept_inbound(draft).is_err());
    assert_eq!(
        store.schedule_summary().unwrap().pending,
        [] as [crate::scheduler::ScheduleTriggerId; 0]
    );
}

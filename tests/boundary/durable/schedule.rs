//! Actual file-backed admission/reopen and independent SQLite writer races.
use crate::durable::{CanonicalStore, InboxStore, SqliteConversationStore};
use crate::runtime::identity::{ConversationId, SessionId, SessionNodeId};
use crate::runtime::types::RuntimeClock;
use crate::scheduler::*;
use chrono::{DateTime, Duration, Utc};
use std::sync::Arc;
struct Clock(DateTime<Utc>);
impl RuntimeClock for Clock {
    fn now(&self) -> DateTime<Utc> {
        self.0
    }
}
fn binding() -> ScheduleBinding {
    ScheduleBinding {
        session_id: SessionId::new("ses_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        node_id: SessionNodeId::new("node_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        conversation_id: ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
    }
}
fn now() -> Clock {
    Clock(
        DateTime::parse_from_rfc3339("2026-10-23T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc),
    )
}
fn create(store: &SchedulerStore, rrule: &str) -> ScheduleValue {
    let ScheduleCommandResult::Applied { receipt } = store
        .command(
            &ScheduleContext {
                binding: binding(),
                settings: serde_json::json!({}),
                workspace_id: None,
            },
            &ScheduleCommand {
                command_id: "one".into(),
                mutation: ScheduleMutation::Create(ScheduleCreate {
                    title: "Reminder".into(),
                    prompt: Some("check result".into()),
                    target: SessionTarget::ThisSession,
                    rrule: rrule.into(),
                    workflow_id: None,
                    workflow_arguments: None,
                }),
            },
            &now(),
            &crate::scheduler::ScheduleCommandAuthority::RuntimeControl,
            None,
            None,
        )
        .unwrap()
    else {
        panic!()
    };
    *receipt
}
#[test]
fn committed_occurrence_and_inbound_survive_reopen_without_refiring() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let store = SqliteConversationStore::open(binding().conversation_id, &path).unwrap();
    let scheduler_path = directory.path().join("scheduler.sqlite3");
    let scheduler = SchedulerStore::open(&scheduler_path).unwrap();
    let created = create(
        &scheduler,
        "DTSTART:20261023T100100Z\nRRULE:FREQ=DAILY;COUNT=1",
    );
    let clock = Clock(now().0 + Duration::seconds(120));
    let claim = scheduler.claim_due(clock.now(), || false).unwrap().unwrap();
    drop(scheduler);
    let ScheduleAdmission::Admitted { inbound, receipt } = store
        .admit_scheduled_target(&binding(), &claim, &clock)
        .unwrap()
    else {
        panic!()
    };
    drop(store);
    let reopened = SqliteConversationStore::open(binding().conversation_id, &path).unwrap();
    let scheduler = SchedulerStore::open(&scheduler_path).unwrap();
    assert_eq!(
        scheduler.dispatches("", 1).unwrap(),
        vec![(claim.clone(), None)]
    );
    let (observed, state) = reopened
        .scheduled_delivery(&binding(), &claim)
        .unwrap()
        .unwrap();
    assert_eq!(state, DeliveryState::Ready);
    assert_eq!(observed, receipt);
    assert!(
        matches!(reopened.admit_scheduled_target(&binding(), &claim, &clock).unwrap(),ScheduleAdmission::Confirmed{receipt:saved} if saved==receipt)
    );
    scheduler.acknowledge(&receipt, clock.now()).unwrap();
    drop(scheduler);
    let scheduler = SchedulerStore::open(&scheduler_path).unwrap();
    scheduler.acknowledge(&receipt, clock.now()).unwrap();
    assert_eq!(scheduler.get(&created.id).unwrap().unwrap().revision, 3);
    assert!(
        scheduler
            .claim_due(clock.now(), || false)
            .unwrap()
            .is_none()
    );
    assert_eq!(reopened.load_pending().unwrap()[0].message, inbound.message);
    assert_eq!(
        reopened.load_canonical().unwrap(),
        [] as [crate::message::types::MessageBlock; 0]
    );
    assert_eq!(reopened.schedule_summary().unwrap().pending.len(), 1);
}
#[test]
fn recurring_saved_targets_and_latest_only_catchup_survive_repeated_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("scheduler.sqlite3");
    let store = SchedulerStore::open(&path).unwrap();
    let created = create(
        &store,
        "DTSTART:20261023T100000Z\nRRULE:FREQ=MINUTELY;INTERVAL=10",
    );
    drop(store);
    let clock = Clock(now().0 + Duration::minutes(37));
    let reopened = SchedulerStore::open(&path).unwrap();
    let claim = reopened.claim_due(clock.now(), || false).unwrap().unwrap();
    assert_eq!(
        claim.trigger.occurrence_utc,
        now().0 + Duration::minutes(30)
    );
    assert_eq!(
        reopened.get(&created.id).unwrap().unwrap().scheduled_at,
        Some(now().0 + Duration::minutes(40))
    );
    drop(reopened);
    let reopened = SchedulerStore::open(&path).unwrap();
    assert!(
        reopened
            .claim_due(now().0 + Duration::days(1), || false)
            .unwrap()
            .is_none()
    );
    assert_eq!(reopened.dispatches("", 10).unwrap(), vec![(claim, None)]);
}
#[test]
fn independent_sqlite_writers_cannot_commit_the_same_occurrence() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let store = SqliteConversationStore::open(binding().conversation_id, &path).unwrap();
    let scheduler = SchedulerStore::open(&directory.path().join("scheduler.sqlite3")).unwrap();
    create(
        &scheduler,
        "DTSTART:20261023T100100Z\nRRULE:FREQ=DAILY;COUNT=1",
    );
    let claim = scheduler
        .claim_due(now().0 + Duration::seconds(60), || false)
        .unwrap()
        .unwrap();
    let other = SqliteConversationStore::open(binding().conversation_id, &path).unwrap();
    let gate = Arc::new(std::sync::Barrier::new(3));
    let handles: Vec<_> = [store, other]
        .into_iter()
        .map(|store| {
            let gate = gate.clone();
            let claim = claim.clone();
            std::thread::spawn(move || {
                gate.wait();
                store
                    .admit_scheduled_target(
                        &binding(),
                        &claim,
                        &Clock(now().0 + Duration::seconds(60)),
                    )
                    .unwrap()
            })
        })
        .collect();
    gate.wait();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(
        results
            .iter()
            .filter(|result| matches!(result, ScheduleAdmission::Admitted { .. }))
            .count(),
        1
    );
    assert_eq!(
        SqliteConversationStore::open_existing(binding().conversation_id, &path)
            .unwrap()
            .load_pending()
            .unwrap()
            .len(),
        1
    );
}

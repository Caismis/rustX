#![allow(clippy::too_many_lines, clippy::large_futures)]
use super::*;
use crate::durable::{InboxStore, JournalStore};
use crate::runtime::types::RuntimeClock;
use crate::scheduler::*;
use chrono::{DateTime, Duration, Utc};
#[derive(Debug)]
struct Clock(Mutex<DateTime<Utc>>);
impl Clock {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(
            DateTime::parse_from_rfc3339("2026-10-23T10:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        )))
    }
    fn add(&self, seconds: i64) {
        *self.0.lock().unwrap() += Duration::seconds(seconds);
    }
}
impl RuntimeClock for Clock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}
fn create(f: &Fixture, key: &str, target: SessionTarget) -> ScheduleCommand {
    let due = f.manager.schedule_clock.now() + Duration::seconds(60);
    ScheduleCommand {
        command_id: key.into(),
        mutation: ScheduleMutation::Create(ScheduleCreate {
            title: "Check".into(),
            prompt: Some("check result".into()),
            workflow_id: None,
            workflow_arguments: None,
            target,
            rrule: format!(
                "DTSTART:{}\nRRULE:FREQ=DAILY;COUNT=1",
                due.format("%Y%m%dT%H%M%SZ")
            ),
        }),
    }
}
fn claim_operation(f: &Fixture, created: &ScheduleValue) -> ScheduleOperation {
    let claim = f
        .manager
        .scheduler
        .claim_due(f.manager.schedule_clock.now(), || false)
        .unwrap()
        .unwrap();
    assert_eq!(claim.trigger.schedule_id, created.id);
    ScheduleOperation::Admit {
        claim: Box::new(claim),
    }
}
fn admit(
    f: &Fixture,
    key: &str,
) -> tokio::task::JoinHandle<Result<ScheduleOperationResult, RuntimeManagerError>> {
    let manager = f.manager.clone();
    let session = f.sessions[0].clone();
    let binding = ScheduleBinding {
        session_id: session.id.clone(),
        node_id: session.active_node.clone(),
        conversation_id: session.active_conversation_id.clone(),
    };
    let claim = ScheduleClaim {
        trigger: ScheduleTriggerId {
            schedule_id: ScheduleId(key.into()),
            admission_revision: 1,
            occurrence_utc: DateTime::UNIX_EPOCH,
        },
        target_session_id: session.id.clone(),
        target: ScheduleTarget::Session {
            session_id: session.id.clone(),
        },
        context: ScheduleContext {
            binding,
            settings: serde_json::json!({}),
            workspace_id: None,
        },
        payload: SchedulePayload::Prompt {
            prompt: "check result".into(),
        },
    };
    tokio::spawn(async move {
        manager
            .schedule_operation(
                &session.id,
                &session.active_node,
                ScheduleOperation::Admit {
                    claim: Box::new(claim),
                },
            )
            .await
    })
}
fn admission(result: ScheduleOperationResult) -> AdmissionReceipt {
    match result {
        ScheduleOperationResult::Admission(
            ScheduleAdmission::Admitted { receipt, .. } | ScheduleAdmission::Confirmed { receipt },
        ) => receipt,
        other => panic!("{other:?}"),
    }
}
fn start(
    f: &Fixture,
    index: usize,
    key: &str,
) -> tokio::task::JoinHandle<Result<ScheduleCommandResult, RuntimeManagerError>> {
    let manager = f.manager.clone();
    let session = f.sessions[index].clone();
    let command = create(f, key, SessionTarget::ThisSession);
    tokio::spawn(async move {
        manager
            .schedule_command(&session.id, &session.active_node, command)
            .await
    })
}
fn receipt(result: ScheduleCommandResult) -> ScheduleValue {
    let ScheduleCommandResult::Applied { receipt } = result else {
        panic!("{result:?}")
    };
    *receipt
}
async fn pending(f: &Fixture, session: &SessionSnapshot) -> usize {
    let access = f
        .manager
        .sessions
        .acquire_session(&session.id, Some(&session.active_node))
        .await
        .unwrap();
    crate::durable::SqliteConversationStore::open_existing(
        access.node.conversation_id.clone(),
        &access.database_path,
    )
    .unwrap()
    .load_pending()
    .unwrap()
    .len()
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cold_one_shot_uses_one_durable_inbox_without_composing_an_agent() {
    bounded(async {
        let mut f = Fixture::with_session_count(None, 1).await;
        let clock = Clock::new();
        f.manager.schedule_clock = clock.clone();
        let created = receipt(start(&f, 0, "one").await.unwrap().unwrap());
        let id = f.id(0).await;
        assert_eq!(f.manager.probe(&id).compositions.load(Ordering::SeqCst), 0);
        clock.add(60);
        let session = &f.sessions[0];
        let operation = claim_operation(&f, &created);
        let result = f
            .manager
            .schedule_operation(&session.id, &session.active_node, operation.clone())
            .await
            .unwrap();
        assert!(matches!(
            result,
            ScheduleOperationResult::Admission(ScheduleAdmission::Admitted { .. })
        ));
        assert_eq!(pending(&f, session).await, 1);
        assert!(f.manager.is_empty());
        let retry = f
            .manager
            .schedule_operation(&session.id, &session.active_node, operation)
            .await
            .unwrap();
        assert!(matches!(
            retry,
            ScheduleOperationResult::Admission(ScheduleAdmission::Confirmed { .. })
        ));
        assert_eq!(pending(&f, session).await, 1);
        f.close().await;
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cold_registration_wins_load_and_caller_cancellation_keeps_the_flight_owned() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let id = f.id(0).await;
        let probe = f.manager.probe(&id);
        probe.storage_before_close.arm();
        let command = admit(&f, "stable");
        probe.storage_before_close.entered().await;
        assert_eq!(f.manager.diagnostics().storage_only, 1);
        command.abort();
        assert!(command.await.unwrap_err().is_cancelled());
        let load = f.load(0);
        probe.joined(1).await;
        assert!(!load.is_finished());
        assert_eq!(probe.compositions.load(Ordering::SeqCst), 0);
        probe.storage_before_close.release();
        let loaded = load.await.unwrap().unwrap();
        assert_eq!(probe.compositions.load(Ordering::SeqCst), 1);
        let result = admission(admit(&f, "stable").await.unwrap().unwrap());
        assert_eq!(result.trigger.schedule_id.0, "stable");
        assert!(loaded.client().validate().is_ok());
        f.close().await;
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pending_creation_reserves_runtime_capacity_independently_of_cold_storage() {
    bounded(async {
        let mut f = Fixture::new().await;
        f.manager
            .registry
            .0
            .lock()
            .unwrap()
            .policy
            .max_resident_runtimes = Some(1);
        let probe = f.manager.probe(&f.id(0).await);
        probe.storage_before_close.arm();
        let command = admit(&f, "storage-during-creation");
        probe.storage_before_close.entered().await;
        let (parked, entered) = tokio::sync::oneshot::channel();
        let (release, waiting) = std::sync::mpsc::channel();
        f.manager
            .configuration
            .test_hooks
            .insert("before_capture_verification", move || {
                parked.send(()).unwrap();
                waiting.recv().unwrap();
            });
        let submission = crate::local_runtime::composition::SubmissionIntent::now();
        let manager = f.manager.clone();
        let settings = SessionPersistentState {
            session_config: None,
            session_resources: None,
            cwd: f.workspaces[1].clone(),
            model: None,
        };
        let creation = tokio::spawn(async move {
            manager
                .create_session_submitted(settings, Vec::new(), submission)
                .await
        });
        entered.await.unwrap();
        assert_eq!(f.manager.diagnostics().storage_only, 1);
        assert_eq!(f.manager.registry.0.lock().unwrap().pending_creations, 1);
        assert_eq!(
            f.load(1).await.unwrap().unwrap_err(),
            RuntimeManagerError::ResidencyCapacity
        );
        release.send(()).unwrap();
        let created = creation.await.unwrap().unwrap();
        f.sessions.push(created.session.clone());
        f.manager.load(&created.session.id, None).await.unwrap();
        assert_eq!(f.manager.diagnostics().loaded, 1);
        assert_eq!(f.manager.diagnostics().storage_only, 1);
        probe.storage_before_close.release();
        admission(command.await.unwrap().unwrap());
        f.close().await;
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cold_schedule_writer_defers_submission_initialization_until_release() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let probe = f.manager.probe(&f.id(0).await);
        probe.storage_before_close.arm();
        let command = admit(&f, "before-submit");
        probe.storage_before_close.entered().await;
        let session = f.sessions[0].clone();
        let intent = f
            .manager
            .accept_submission_intent(
                &session.id,
                &session.active_node,
                crate::local_runtime::composition::SubmissionIntent::now(),
            )
            .unwrap();
        let manager = f.manager.clone();
        let submission =
            tokio::spawn(async move { manager.record_submission_intent(intent).await });
        probe.joined(1).await;
        assert!(!submission.is_finished());
        assert_eq!(probe.compositions.load(Ordering::SeqCst), 0);
        assert_eq!(f.manager.diagnostics().storage_only, 1);
        probe.storage_before_close.release();
        admission(command.await.unwrap().unwrap());
        submission.await.unwrap().unwrap();
        let loaded = f.load(0).await.unwrap().unwrap();
        assert!(loaded.client().validate().is_ok());
        assert_eq!(probe.compositions.load(Ordering::SeqCst), 1);
        assert_eq!(f.manager.diagnostics().storage_only, 0);
        f.close().await;
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn load_registration_wins_and_storage_reselects_the_resident_owner() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let id = f.id(0).await;
        let probe = f.manager.probe(&id);
        probe.before_compose.arm();
        let load = f.load(0);
        probe.before_compose.entered().await;
        let command = admit(&f, "one");
        probe
            .storage_joined
            .subscribe()
            .wait_for(|n| *n == 1)
            .await
            .unwrap();
        assert!(!command.is_finished());
        probe.before_compose.release();
        let loaded = load.await.unwrap().unwrap();
        admission(command.await.unwrap().unwrap());
        assert_eq!(f.manager.diagnostics().storage_only, 0);
        assert!(loaded.client().validate().is_ok());
        f.close().await;
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn storage_commands_join_release_without_reusing_another_commands_result() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let probe = f.manager.probe(&f.id(0).await);
        probe.storage_before_close.arm();
        let first = admit(&f, "first");
        probe.storage_before_close.entered().await;
        let second = admit(&f, "second");
        probe
            .storage_joined
            .subscribe()
            .wait_for(|n| *n == 1)
            .await
            .unwrap();
        probe.storage_before_close.release();
        let a = admission(first.await.unwrap().unwrap());
        let b = admission(second.await.unwrap().unwrap());
        assert_eq!(a.trigger.schedule_id.0, "first");
        assert_eq!(b.trigger.schedule_id.0, "second");
        assert!(f.manager.is_empty());
        f.close().await;
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_nodes_residency_does_not_refuse_cold_admission_or_change_selection() {
    bounded(async {
        let mut f = Fixture::with_session_count(None, 1).await;
        let branch = super::session_claim::second_node(&f).await;
        let clock = Clock::new();
        f.manager.schedule_clock = clock.clone();
        {
            f.manager
                .registry
                .0
                .lock()
                .unwrap()
                .policy
                .max_resident_runtimes = Some(1);
        }
        let b = f
            .manager
            .load(&branch.id, Some(&branch.active_node))
            .await
            .unwrap();
        let original = f.sessions[0].clone();
        let created = receipt(start(&f, 0, "one").await.unwrap().unwrap());
        clock.add(60);
        let result = f
            .manager
            .schedule_operation(
                &original.id,
                &original.active_node,
                claim_operation(&f, &created),
            )
            .await
            .unwrap();
        assert!(matches!(
            result,
            ScheduleOperationResult::Admission(ScheduleAdmission::Admitted { .. })
        ));
        assert_eq!(pending(&f, &original).await, 1);
        assert!(b.client().validate().is_ok());
        assert!(matches!(
            f.manager
                .load(&original.id, Some(&original.active_node))
                .await,
            Err(RuntimeManagerError::SessionAlreadyResident { .. })
        ));
        assert_eq!(
            f.manager
                .sessions
                .read_session(&original.id)
                .await
                .unwrap()
                .active_node,
            original.active_node
        );
        f.manager.unload(b.conversation_id()).await.unwrap();
        let a = f
            .manager
            .load(&original.id, Some(&original.active_node))
            .await
            .unwrap();
        f.gates[0].wait_entered().await;
        assert_eq!(pending(&f, &original).await, 0);
        assert!(a.client().validate().is_ok());
        f.close().await;
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retirement_before_final_commit_refuses_mutation_and_joins_cold_allocation() {
    bounded(async {
        use crate::local_runtime::session::deletion::SessionDeleteResult;
        let f = Fixture::with_session_count(None, 1).await;
        let revision = super::deletion::deletion_revision(&f, 0).await;
        let probe = f.manager.probe(&f.id(0).await);
        probe.storage_before_commit.arm();
        let command = admit(&f, "one");
        probe.storage_before_commit.entered().await;
        probe.after_delete_fence.arm();
        let delete = super::deletion::delete_task(&f, 0, revision);
        probe.after_delete_fence.entered().await;
        probe.storage_before_commit.release();
        assert!(command.await.unwrap().is_err());
        probe.after_delete_fence.release();
        assert!(matches!(
            delete.await.unwrap().unwrap(),
            SessionDeleteResult::Deleted { .. }
        ));
        assert!(f.manager.is_empty());
        f.close().await;
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deleting_the_origin_only_pauses_its_fixed_session_target() {
    bounded(async {
        use crate::local_runtime::session::deletion::SessionDeleteResult;
        let mut f = Fixture::new().await;
        let clock = Clock::new();
        f.manager.schedule_clock = clock.clone();
        let origin = &f.sessions[0];
        let other = &f.sessions[1];
        let mut values = Vec::new();
        for (key, target) in [
            ("fixed", SessionTarget::ThisSession),
            ("once", SessionTarget::NewOnce),
            ("new", SessionTarget::New),
        ] {
            let value = receipt(
                f.manager
                    .schedule_command(&origin.id, &origin.active_node, create(&f, key, target))
                    .await
                    .unwrap(),
            );
            assert_eq!(
                f.manager
                    .schedule_get(&other.id, &other.active_node, value.id.clone())
                    .await
                    .unwrap()
                    .unwrap(),
                value
            );
            values.push(value);
        }
        let reserved = values[1].target.session_id().unwrap();
        assert!(f.manager.sessions.read_session(reserved).await.is_err());
        let revision = super::deletion::deletion_revision(&f, 0).await;
        assert!(matches!(
            f.manager
                .delete_session(&origin.id, &revision)
                .await
                .unwrap(),
            SessionDeleteResult::Deleted { .. }
        ));
        let fixed = f.manager.scheduler.get(&values[0].id).unwrap().unwrap();
        assert_eq!(fixed.status, ScheduleStatus::Paused);
        assert_eq!(fixed.last_error.unwrap().code, "missing_target");
        clock.add(60);
        for value in &values[1..] {
            assert_eq!(
                f.manager.scheduler.get(&value.id).unwrap().as_ref(),
                Some(value)
            );
            let ScheduleOperation::Admit { claim } = claim_operation(&f, value) else {
                unreachable!()
            };
            let settings: SessionPersistentState =
                serde_json::from_value(claim.context.settings.clone()).unwrap();
            assert_eq!(settings.cwd, f.workspaces[0]);
            let workspace = claim
                .context
                .workspace_id
                .as_deref()
                .map(uuid::Uuid::parse_str)
                .transpose()
                .unwrap();
            let (a, b) = tokio::join!(
                f.manager.create_scheduled_session(
                    &claim.target_session_id,
                    settings.clone(),
                    workspace
                ),
                f.manager
                    .create_scheduled_session(&claim.target_session_id, settings, workspace)
            );
            let binding = a.unwrap();
            assert_eq!(b.unwrap(), binding);
            assert_ne!(binding.session_id, origin.id);
            if value.id == values[1].id {
                assert_eq!(&binding.session_id, reserved);
            }
            let result = f
                .manager
                .schedule_operation(
                    &binding.session_id,
                    &binding.node_id,
                    ScheduleOperation::Admit { claim },
                )
                .await
                .unwrap();
            let accepted = admission(result);
            assert_eq!(accepted.binding, binding);
            f.manager
                .scheduler
                .acknowledge(&accepted, clock.now())
                .unwrap();
            assert_eq!(
                f.manager
                    .scheduler
                    .get(&value.id)
                    .unwrap()
                    .unwrap()
                    .last_delivery
                    .unwrap()
                    .target_session_id,
                binding.session_id
            );
        }
        f.close().await;
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_drain_fences_cold_commit_and_waits_for_physical_release() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let probe = f.manager.probe(&f.id(0).await);
        probe.storage_before_commit.arm();
        let command = admit(&f, "one");
        probe.storage_before_commit.entered().await;
        f.host.begin_drain();
        let host = f.host.clone();
        let drain = tokio::spawn(async move { host.drain().await });
        assert!(!drain.is_finished());
        probe.storage_before_commit.release();
        assert!(command.await.unwrap().is_err());
        assert_eq!(drain.await.unwrap(), [] as [std::string::String; 0]);
        assert!(f.manager.is_empty());
        assert_eq!(pending(&f, &f.sessions[0]).await, 0);
        assert_eq!(f.manager.diagnostics().schedule_commits, 0);
        f.close().await;
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_close_keeps_the_writer_reserved_but_preserves_the_committed_receipt() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let id = f.id(0).await;
        let probe = f.manager.probe(&id);
        probe.fail_storage_close_once.store(true, Ordering::SeqCst);
        let created = admission(admit(&f, "one").await.unwrap().unwrap());
        assert_eq!(f.manager.diagnostics().storage_only, 1);
        assert!(f.load(0).await.unwrap().is_err());
        assert!(f.manager.unload(&id).await.is_err());
        let access = f
            .manager
            .sessions
            .acquire_session(&f.sessions[0].id, None)
            .await
            .unwrap();
        let store =
            crate::durable::SqliteConversationStore::open_existing(id, &access.database_path)
                .unwrap();
        assert_eq!(
            store.schedule_summary().unwrap().pending,
            vec![created.trigger]
        );
        assert!(!f.manager.is_empty());
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn panicked_storage_operation_rolls_back_and_proves_writer_release() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let probe = f.manager.probe(&f.id(0).await);
        probe.panic_storage_once.store(true, Ordering::SeqCst);
        assert!(admit(&f, "one").await.unwrap().is_err());
        assert!(f.manager.is_empty());
        assert_eq!(
            admission(admit(&f, "one").await.unwrap().unwrap())
                .trigger
                .schedule_id
                .0,
            "one"
        );
        f.close().await;
    })
    .await;
}

fn driver(f: &Fixture) -> tokio::task::JoinHandle<Result<(), RuntimeManagerError>> {
    let manager = f.manager.clone();
    tokio::spawn(async move { manager.run_schedule_driver().await })
}
fn manual_driver(
    f: &mut Fixture,
) -> (
    Arc<Clock>,
    Arc<crate::runtime::monotonic::ManualMonotonicClock>,
    watch::Receiver<u64>,
) {
    let utc = Clock::new();
    let monotonic = Arc::new(crate::runtime::monotonic::ManualMonotonicClock::new());
    f.manager.schedule_clock = utc.clone();
    f.manager.clock = monotonic.clone();
    let (waiting, receiver) = watch::channel(u64::MAX);
    f.manager.registry.0.lock().unwrap().schedule_waiting = Some(waiting);
    (utc, monotonic, receiver)
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn driver_scans_empty_inventory_without_activating_ordinary_runtime_or_human_pending() {
    bounded(async {
        let mut f = Fixture::new().await;
        let (_utc, _monotonic, mut waiting) = manual_driver(&mut f);
        for (index, source) in [
            (0, crate::message::types::UserSource::Human),
            (1, crate::message::types::UserSource::Runtime),
        ] {
            let session = &f.sessions[index];
            let access = f
                .manager
                .sessions
                .acquire_session(&session.id, None)
                .await
                .unwrap();
            let store = crate::durable::SqliteConversationStore::open(
                access.node.conversation_id.clone(),
                &access.database_path,
            )
            .unwrap();
            store
                .accept_inbound(crate::durable::InboundDraft {
                    message_id: None,
                    source,
                    kind: crate::message::types::InboundKind::Message,
                    content: input("scheduler: spoofed text"),
                    timestamp: Utc::now(),
                    correlation: None,
                })
                .unwrap();
        }
        let task = driver(&f);
        waiting
            .wait_for(|deadline| *deadline == 30_000)
            .await
            .unwrap();
        assert_eq!(f.manager.schedule_driver_diagnostics().stores_visited, 0);
        for index in 0..2 {
            assert_eq!(
                f.manager
                    .probe(&f.id(index).await)
                    .compositions
                    .load(Ordering::SeqCst),
                0
            );
            assert_eq!(pending(&f, &f.sessions[index]).await, 1);
        }
        assert!(f.manager.run_schedule_driver().await.is_err());
        f.host.begin_drain();
        assert!(task.await.unwrap().is_ok());
        assert!(f.manager.run_schedule_driver().await.is_ok());
        assert_eq!(f.host.drain().await, [] as [std::string::String; 0]);
        assert!(f.manager.is_empty());
        f.close().await;
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn target_reconciliation_repairs_a_missed_retirement_beyond_the_first_page() {
    bounded(async {
        use crate::local_runtime::session::deletion::SessionDeleteResult;
        let mut f = Fixture::new().await;
        let (clock, _, mut waiting) = manual_driver(&mut f);
        let origin = &f.sessions[0];
        let revision = super::deletion::deletion_revision(&f, 0).await;
        assert!(matches!(
            f.manager
                .delete_session(&origin.id, &revision)
                .await
                .unwrap(),
            SessionDeleteResult::Deleted { .. }
        ));
        let insert = |session_id| {
            let context = ScheduleContext {
                binding: ScheduleBinding {
                    session_id,
                    node_id: origin.active_node.clone(),
                    conversation_id: origin.active_conversation_id.clone(),
                },
                settings: serde_json::Value::Null,
                workspace_id: None,
            };
            receipt(
                f.manager
                    .scheduler
                    .command(
                        &context,
                        &create(
                            &f,
                            context.binding.session_id.as_str(),
                            SessionTarget::ThisSession,
                        ),
                        clock.as_ref(),
                        &ScheduleCommandAuthority::RuntimeControl,
                        None,
                        None,
                    )
                    .unwrap(),
            )
        };
        let missed = insert(origin.id.clone());
        clock.add(60);
        for i in 0..64 {
            insert(SessionId::new(format!(
                "ses_00000000-0000-7000-8000-{i:012}"
            )));
        }
        let task = driver(&f);
        waiting
            .wait_for(|deadline| *deadline == 30_000)
            .await
            .unwrap();
        let repaired = f.manager.scheduler.get(&missed.id).unwrap().unwrap();
        assert_eq!(repaired.status, ScheduleStatus::Paused);
        assert_eq!(repaired.last_error.unwrap().code, "missing_target");
        assert_eq!(f.manager.schedule_driver_diagnostics().stores_visited, 0);
        f.manager.schedule_stop.cancel();
        task.await.unwrap().unwrap();
        let other = &f.sessions[1];
        let retarget = ScheduleCommand {
            command_id: "retarget".into(),
            mutation: ScheduleMutation::Edit(ScheduleEdit {
                id: missed.id,
                revision: repaired.revision,
                action: ScheduleAction::Update,
                title: None,
                rrule: None,
                target: Some(SessionTarget::ThisSession),
                active: Some(true),
                prompt: None,
                workflow_id: None,
                workflow_arguments: None,
            }),
        };
        let resumed = receipt(
            f.manager
                .schedule_command(&other.id, &other.active_node, retarget)
                .await
                .unwrap(),
        );
        assert_eq!(resumed.scheduled_at, missed.scheduled_at);
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lost_creation_hint_is_reconciled_from_an_empty_index_with_controlled_clocks() {
    bounded(async {
        use futures_util::FutureExt;
        let mut f = Fixture::with_session_count(None, 1).await;
        let (utc, monotonic, mut waiting) = manual_driver(&mut f);
        let created = receipt(start(&f, 0, "lost").await.unwrap().unwrap());
        assert!(
            f.manager
                .schedule_changed
                .notified()
                .now_or_never()
                .is_some()
        );
        let task = driver(&f);
        waiting
            .wait_for(|deadline| *deadline == 30_000)
            .await
            .unwrap();
        utc.add(120);
        monotonic.advance(30_000);
        f.gates[0].wait_entered().await;
        let schedule = f
            .manager
            .schedule_get(&f.sessions[0].id, &f.sessions[0].active_node, created.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(schedule.status, ScheduleStatus::Ended);
        assert_eq!(schedule.revision, 3);
        assert_eq!(
            schedule.last_delivery.unwrap().target_session_id,
            f.sessions[0].id
        );
        f.host.begin_drain();
        f.gates[0].release();
        assert!(task.await.unwrap().is_ok());
        assert_eq!(f.host.drain().await, [] as [std::string::String; 0]);
        assert!(f.manager.is_empty());
        f.close().await;
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn activation_rechecks_adopted_native_target_before_composition() {
    bounded(async {
        let mut f = Fixture::with_session_count(None, 1).await;
        let clock = Clock::new();
        f.manager.schedule_clock = clock.clone();
        let created = receipt(start(&f, 0, "one").await.unwrap().unwrap());
        clock.add(60);
        let session = &f.sessions[0];
        let ScheduleOperationResult::Admission(ScheduleAdmission::Admitted {
            receipt: snapshot,
            inbound,
        }) = f
            .manager
            .schedule_operation(
                &session.id,
                &session.active_node,
                claim_operation(&f, &created),
            )
            .await
            .unwrap()
        else {
            panic!()
        };
        let access = f
            .manager
            .sessions
            .acquire_session(&session.id, None)
            .await
            .unwrap();
        let store = crate::durable::SqliteConversationStore::open(
            access.node.conversation_id.clone(),
            &access.database_path,
        )
        .unwrap();
        store.adopt_pending_batch(inbound.sequence, None).unwrap();
        drop(store);
        drop(access);
        f.manager
            .activate_scheduled_target(&snapshot.binding, &snapshot.trigger)
            .await
            .unwrap();
        assert!(f.manager.is_empty());
        assert_eq!(
            f.manager
                .probe(&session.active_conversation_id)
                .compositions
                .load(Ordering::SeqCst),
            0
        );
        f.close().await;
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fork_reads_the_same_product_definition_without_copying_it() {
    use crate::durable::{CanonicalStore, SqliteConversationStore};
    use crate::message::types::{InboundKind, MessageBlock, UserMessageBlock, UserSource};

    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let original = receipt(start(&f, 0, "stable").await.unwrap().unwrap());
        let source = &f.sessions[0];
        let access = f
            .manager
            .sessions
            .acquire_session(&source.id, None)
            .await
            .unwrap();
        let store = SqliteConversationStore::open(
            access.node.conversation_id.clone(),
            &access.database_path,
        )
        .unwrap();
        let boundary = crate::runtime::identity::MessageId::new("schedule-fork-boundary");
        store
            .append_canonical(&MessageBlock::User(UserMessageBlock {
                id: boundary.clone(),
                content: Vec::new(),
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            }))
            .unwrap();
        let revision = store.load_head().unwrap().revision;
        drop(store);
        drop(access);
        let forked = f
            .manager
            .sessions
            .fork_session(&source.id, Some(&source.active_node), revision, &boundary)
            .await
            .unwrap()
            .session;
        assert_eq!(f.manager.schedule_list(&forked.id,&forked.active_node,0,100).await.unwrap(),vec![original.clone()]);
        let edit=ScheduleCommand {command_id:"fork-edit".into(),mutation: ScheduleMutation::Edit(serde_json::from_value(serde_json::json!({"id":original.id,"revision":1,"action":"update","title":"Managed from the fork"})).unwrap())};
        let result=receipt(f.manager.schedule_command(&forked.id,&forked.active_node,edit).await.unwrap());
        assert_eq!(result.target, original.target);
        assert_eq!(f.manager.schedule_get(&source.id,&source.active_node,original.id).await.unwrap(),Some(result));
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn required_write_failure_fences_retries_until_explicit_native_recovery() {
    bounded(async {
        let mut f = Fixture::with_session_count(None, 1).await;
        let clock = Clock::new();
        f.manager.schedule_clock = clock.clone();
        let created = receipt(start(&f, 0, "one").await.unwrap().unwrap());
        clock.add(60);
        let session = &f.sessions[0];
        let operation = claim_operation(&f, &created);
        f.manager
            .probe(&session.active_conversation_id)
            .fail_storage_accept_once
            .store(true, Ordering::SeqCst);
        assert!(matches!(
            f.manager
                .schedule_operation(&session.id, &session.active_node, operation.clone())
                .await,
            Err(RuntimeManagerError::ScheduleStore(_))
        ));
        assert_eq!(pending(&f, session).await, 0);
        assert_eq!(
            f.manager.diagnostics().schedule_write_fenced,
            vec![session.active_conversation_id.clone()]
        );
        assert!(
            f.manager
                .schedule_operation(&session.id, &session.active_node, operation.clone())
                .await
                .unwrap_err()
                .to_string()
                .contains("recovery")
        );
        let summary = f
            .manager
            .recover_schedule_storage(&session.id, &session.active_node)
            .await
            .unwrap();
        assert_eq!(
            summary.pending,
            [] as [crate::scheduler::ScheduleTriggerId; 0]
        );
        assert_eq!(
            f.manager.diagnostics().schedule_write_fenced,
            [] as [crate::runtime::identity::ConversationId; 0]
        );
        assert!(matches!(
            f.manager
                .schedule_operation(&session.id, &session.active_node, operation)
                .await
                .unwrap(),
            ScheduleOperationResult::Admission(ScheduleAdmission::Admitted { .. })
        ));
        assert_eq!(pending(&f, session).await, 1);
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn utc_rollback_after_claim_keeps_the_same_occurrence_eligible() {
    bounded(async {
        let mut f = Fixture::with_session_count(None, 1).await;
        let clock = Clock::new();
        f.manager.schedule_clock = clock.clone();
        let created = receipt(start(&f, 0, "one").await.unwrap().unwrap());
        clock.add(60);
        let session = f.sessions[0].clone();
        let probe = f.manager.probe(&session.active_conversation_id);
        probe.storage_before_commit.arm();
        let operation = claim_operation(&f, &created);
        let manager = f.manager.clone();
        let task_operation = operation.clone();
        let task_session = session.clone();
        let task = tokio::spawn(async move {
            manager
                .schedule_operation(&task_session.id, &task_session.active_node, task_operation)
                .await
        });
        probe.storage_before_commit.entered().await;
        clock.add(-120);
        probe.storage_before_commit.release();
        assert!(matches!(
            task.await.unwrap().unwrap(),
            ScheduleOperationResult::Admission(ScheduleAdmission::Admitted { .. })
        ));
        assert_eq!(pending(&f, &session).await, 1);
        clock.add(120);
        assert!(matches!(
            f.manager
                .schedule_operation(&session.id, &session.active_node, operation)
                .await
                .unwrap(),
            ScheduleOperationResult::Admission(ScheduleAdmission::Confirmed { .. })
        ));
        f.close().await;
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hot_schedule_operation_lease_is_joined_before_runtime_writer_retirement() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let loaded = f.load(0).await.unwrap().unwrap();
        let id = loaded.conversation_id().clone();
        let probe = f.manager.probe(&id);
        probe.before_operation.arm();
        let command = admit(&f, "one");
        probe.before_operation.entered().await;
        let unload = unload_task(&f, id.clone());
        probe
            .draining_operations
            .subscribe()
            .wait_for(|draining| *draining)
            .await
            .unwrap();
        assert!(!unload.is_finished());
        probe.before_operation.release();
        let created = admission(command.await.unwrap().unwrap());
        unload.await.unwrap().unwrap();
        assert_eq!(f.manager.residency(&id), ResidencyState::Unloaded);
        assert_eq!(created.binding.conversation_id, id);
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn driver_repairs_a_lost_acknowledgement_without_repeating_target_admission() {
    bounded(async {
        let mut f = Fixture::with_session_count(None, 1).await;
        let (utc, _, _) = manual_driver(&mut f);
        let created = receipt(start(&f, 0, "lost-ack").await.unwrap().unwrap());
        utc.add(60);
        let session = &f.sessions[0];
        let accepted = admission(
            f.manager
                .schedule_operation(
                    &session.id,
                    &session.active_node,
                    claim_operation(&f, &created),
                )
                .await
                .unwrap(),
        );
        assert!(
            f.manager
                .scheduler
                .get(&created.id)
                .unwrap()
                .unwrap()
                .last_delivery
                .is_none()
        );
        let task = driver(&f);
        f.gates[0].wait_entered().await;
        let delivery = f
            .manager
            .scheduler
            .get(&created.id)
            .unwrap()
            .unwrap()
            .last_delivery
            .unwrap();
        assert_eq!(delivery.occurrence_id, accepted.trigger.correlation());
        assert_eq!(delivery.delivered_at, accepted.accepted_at);
        assert_eq!(pending(&f, session).await, 0);
        f.host.begin_drain();
        f.gates[0].release();
        task.await.unwrap().unwrap();
        assert_eq!(f.host.drain().await.len(), 0);
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn prepared_live_read_rechecks_tombstoned_residue_after_allocation_lock() {
    bounded(async {
        use crate::local_runtime::session::deletion::SessionDeleteResult;
        let f = Fixture::new().await;
        let session = &f.sessions[0];
        let plan = f
            .manager
            .sessions
            .catalog
            .lock()
            .await
            .plan_schedule_read(
                &session.id,
                &session.active_node,
                f.manager.sessions.catalog.clone(),
            )
            .unwrap();
        let database = plan.database_path.clone();
        let revision = super::deletion::deletion_revision(&f, 0).await;
        let gate = Arc::new(crate::runtime::conversation_runtime::Gate::default());
        let release = gate.arm_scoped();
        f.manager.sessions.install_delete_cleanup_gate(gate.clone());
        let sessions = f.manager.sessions.clone();
        let id = session.id.clone();
        let deletion = tokio::spawn(async move { sessions.delete_session(&id, &revision).await });
        gate_entered(&gate).await;
        assert!(database.is_file());
        assert!(
            tokio::task::spawn_blocking(move || plan.open())
                .await
                .unwrap()
                .is_err()
        );
        drop(release);
        assert!(matches!(
            deletion.await.unwrap().unwrap(),
            SessionDeleteResult::Deleted { .. }
        ));
        f.close().await;
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_read_retention_excludes_destructive_allocation_and_allows_metadata_edits() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let session = &f.sessions[0];
        let plan = f
            .manager
            .sessions
            .catalog
            .lock()
            .await
            .plan_schedule_read(
                &session.id,
                &session.active_node,
                f.manager.sessions.catalog.clone(),
            )
            .unwrap();
        let allocation = plan.allocation_path.clone();
        f.manager
            .sessions
            .rename_session(&session.id, "New display name")
            .await
            .unwrap();
        let store = tokio::task::spawn_blocking(move || plan.open())
            .await
            .unwrap()
            .unwrap();
        let product =
            crate::runtime::local_storage::ProductRoot::existing(&f.archive_root).unwrap();
        assert!(
            crate::runtime::local_storage::ConversationExclusion::acquire(&product, &allocation)
                .is_err()
        );
        drop(store);
        assert!(
            crate::runtime::local_storage::ConversationExclusion::acquire(&product, &allocation)
                .is_ok()
        );
        f.close().await;
    })
    .await;
}

mod fleet;
mod workflow;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler85_review_stalled_activations_cannot_starve_a_healthy_due_source() {
    bounded(async {
        let mut f = Fixture::with_session_count(None, 17).await;
        assert_eq!(f.manager.policy().max_resident_runtimes, None);
        let (utc, _monotonic, _waiting) = manual_driver(&mut f);
        let mut created = Vec::new();
        for i in 0..17 {
            created.push(receipt(
                start(&f, i, &format!("fairness-{i}"))
                    .await
                    .unwrap()
                    .unwrap(),
            ));
        }
        utc.add(60);
        let mut loads = Vec::new();
        let mut probes = Vec::new();
        for (i, created) in created.iter().take(16).enumerate() {
            f.manager
                .schedule_operation(
                    &f.sessions[i].id,
                    &f.sessions[i].active_node,
                    claim_operation(&f, created),
                )
                .await
                .unwrap();
            let probe = f.manager.probe(&f.sessions[i].active_conversation_id);
            probe.before_compose.arm();
            loads.push(f.load(i));
            probe.before_compose.entered().await;
            probes.push(probe);
        }
        let mut changes = f.manager.schedule_catalog_changes();
        let driver = driver(&f);
        let healthy = &f.sessions[16];
        loop {
            changes.changed().await.unwrap();
            let current = f
                .manager
                .schedule_get(&healthy.id, &healthy.active_node, created[16].id.clone())
                .await
                .unwrap()
                .unwrap();
            if current.last_delivery.is_some() {
                break;
            }
        }
        assert!(loads.iter().all(|load| !load.is_finished()));
        f.manager.schedule_stop.cancel();
        driver.await.unwrap().unwrap();
        for probe in probes {
            probe.before_compose.release();
        }
        for load in loads {
            load.await.unwrap().unwrap();
        }
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler85_review_busy_hot_writer_does_not_block_activation_or_other_sessions() {
    bounded(async {
        let mut f = Fixture::new().await;
        let utc = Clock::new();
        f.manager.schedule_clock = utc.clone();
        let resident = f.load(0).await.unwrap().unwrap();
        resident
            .inspect_runtime()
            .unwrap()
            .submit_inbound(input("request-A"))
            .await
            .unwrap();
        f.gates[0].wait_entered().await;
        let created = receipt(start(&f, 0, "pending-target").await.unwrap().unwrap());
        utc.add(60);
        let ScheduleOperationResult::Admission(ScheduleAdmission::Admitted {
            receipt: snapshot,
            ..
        }) = f
            .manager
            .schedule_operation(
                &f.sessions[0].id,
                &f.sessions[0].active_node,
                claim_operation(&f, &created),
            )
            .await
            .unwrap()
        else {
            panic!("pending native target")
        };
        assert_eq!(pending(&f, &f.sessions[0]).await, 1);
        let access = f
            .manager
            .sessions
            .acquire_session(&f.sessions[0].id, None)
            .await
            .unwrap();
        let competitor = rusqlite::Connection::open(&access.database_path).unwrap();
        competitor.execute_batch("BEGIN IMMEDIATE").unwrap();
        let probe = f.manager.probe(resident.conversation_id());
        let mut busy = probe.schedule_writer_busy.subscribe();
        let command = admit(&f, "busy-hot-command");
        busy.wait_for(|v| *v).await.unwrap();
        let binding = ScheduleBinding {
            session_id: f.sessions[0].id.clone(),
            node_id: f.sessions[0].active_node.clone(),
            conversation_id: resident.conversation_id().clone(),
        };
        let trigger = snapshot.trigger;
        let manager = f.manager.clone();
        let mut activation =
            tokio::spawn(
                async move { manager.activate_scheduled_target(&binding, &trigger).await },
            );
        let mut other = f.load(1);
        let progress = tokio::time::timeout(std::time::Duration::from_secs(15), async {
            (&mut activation).await.unwrap().unwrap();
            let other = (&mut other).await.unwrap().unwrap();
            f.manager.unload(other.conversation_id()).await.unwrap();
        })
        .await;
        competitor.execute_batch("ROLLBACK").unwrap();
        admission(command.await.unwrap().unwrap());
        if !activation.is_finished() {
            activation.await.unwrap().unwrap();
        }
        if !other.is_finished() {
            other.await.unwrap().unwrap();
        }
        drop(access);
        f.close().await;
        assert!(
            progress.is_ok(),
            "a busy hot writer stalled native activation or another Session's admission"
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn archived_cold_trigger_keeps_its_receipt_without_admitting_execution() {
    bounded(async {
        let mut f = Fixture::with_session_count(None, 1).await;
        let clock = Clock::new();
        f.manager.schedule_clock = clock.clone();
        let created = receipt(start(&f, 0, "archive-ready").await.unwrap().unwrap());
        let id = f.id(0).await;
        let session = &f.sessions[0];
        clock.add(60);
        f.manager
            .schedule_operation(
                &session.id,
                &session.active_node,
                claim_operation(&f, &created),
            )
            .await
            .unwrap();
        let access = f
            .manager
            .sessions
            .acquire_session(&session.id, Some(&session.active_node))
            .await
            .unwrap();
        let store = crate::durable::SqliteConversationStore::open_existing(
            id.clone(),
            &access.database_path,
        )
        .unwrap();
        let trigger = store.schedule_summary().unwrap().ready[0].clone();
        let accepted = store
            .lookup_inbound(&trigger.correlation())
            .unwrap()
            .unwrap();
        let database_path = access.database_path.clone();
        drop(store);
        drop(access);
        f.manager.archive_thread(id.clone(), true).await.unwrap();
        let binding = ScheduleBinding {
            session_id: session.id.clone(),
            node_id: session.active_node.clone(),
            conversation_id: id.clone(),
        };
        assert!(
            f.manager
                .activate_scheduled_target(&binding, &trigger)
                .await
                .unwrap_err()
                .to_string()
                .contains("archived")
        );
        assert_eq!(f.manager.probe(&id).compositions.load(Ordering::SeqCst), 0);
        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
        assert!(f.manager.is_empty());
        f.manager.archive_thread(id.clone(), false).await.unwrap();
        let loaded = f.manager.load(&session.id, None).await.unwrap();
        assert!(loaded.client().validate().is_ok());
        f.gates[0].wait_entered().await;
        let store =
            crate::durable::SqliteConversationStore::open_existing(id.clone(), &database_path)
                .unwrap();
        assert_eq!(
            store.load_pending().unwrap(),
            [] as [crate::durable::inbox::PendingInboundItem; 0]
        );
        assert_eq!(
            store.lookup_inbound(&trigger.correlation()).unwrap(),
            Some(accepted)
        );
        f.manager
            .activate_scheduled_target(&binding, &trigger)
            .await
            .unwrap();
        let live = loaded.inspect_runtime().unwrap();
        let settled = live.settlement_signal().notified();
        f.gates[0].release();
        settled.await;
        f.close().await;
        let adoptions = store
            .read_events(None, 100)
            .unwrap()
            .events
            .into_iter()
            .filter_map(|event| match event.event {
                RuntimeEvent::InboundTurnAdopted { message_ids } => Some(message_ids),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(adoptions, vec![vec![trigger.message_id()]]);
        assert_eq!(f.manager.probe(&id).compositions.load(Ordering::SeqCst), 1);
        assert_eq!(f.provider.request_bodies().len(), 1);
    })
    .await;
}

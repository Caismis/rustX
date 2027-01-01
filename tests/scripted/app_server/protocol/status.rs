use super::*;
use crate::app_server::thread_status::ThreadStatus;
use crate::local_runtime::session_runtime_manager::ResidencyState;

pub(super) async fn read(
    connection: &AppServerConnection,
    id: &crate::runtime::identity::ConversationId,
) -> crate::app_server::thread_status::Thread {
    loop {
        let response = connection
            .handle_request(Request {
                jsonrpc: JsonRpcVersion::V2,
                id: RequestId::Integer(700),
                call: Method::ThreadRead {
                    thread_id: id.clone(),
                },
            })
            .await;
        match response {
            Response::Success(response) => {
                let MethodResult::Thread { thread } = response.result else {
                    panic!("Thread read");
                };
                return thread;
            }
            Response::Failure(Failure {
                error:
                    RpcError {
                        data: Some(ErrorData::ObservationUnavailable { .. }),
                        ..
                    },
                ..
            }) => loop {
                if let NotificationMethod::ThreadStatusChanged(entry) =
                    connection.next_notification().await.notification
                    && &entry.thread_id == id
                {
                    break;
                }
            },
            other @ Response::Failure(_) => panic!("Thread read: {other:?}"),
        }
    }
}
pub(super) async fn next_status(
    connection: &AppServerConnection,
    id: &crate::runtime::identity::ConversationId,
    status: &ThreadStatus,
) -> crate::app_server::thread_status::ThreadStatusEntry {
    loop {
        let notification = connection.next_notification().await;
        if let NotificationMethod::ThreadStatusChanged(entry) = notification.notification
            && &entry.thread_id == id
            && &entry.status == status
        {
            return entry;
        }
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thread_status_first_listener_catches_up_without_an_attachment() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let id = f.id(0).await;
        let probe = f.manager.probe(&id);
        let managed = f.load(0).await.unwrap().unwrap();
        probe.status_before_wait.entered().await;
        let runtime = managed.inspect_runtime().unwrap();
        runtime.submit_inbound(input("status work")).await.unwrap();
        f.gates[0].wait_entered().await;
        assert_eq!(
            probe
                .status_captures
                .load(std::sync::atomic::Ordering::SeqCst),
            0
        );

        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let active = ThreadStatus::Active {
            active_flags: vec![],
        };
        let running = next_status(&connection, &id, &active).await;
        let done = runtime.settlement_signal().notified();
        f.gates[0].release();
        done.await;
        let settled = next_status(&connection, &id, &ThreadStatus::Idle).await;
        assert!(settled.revision > running.revision);
        assert_eq!(connection.attachment_counts(), (0, 0));
        drop((connection, runtime, managed));
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thread_status_cold_reads_running_settlement_and_unload_need_no_attachment() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let id = f.id(0).await;
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        assert_eq!(read(&connection, &id).await.status, ThreadStatus::NotLoaded);
        let MethodResult::Threads { data, .. } = call(
            &connection,
            701,
            Method::ThreadList {
                offset: 0,
                limit: 64,
                archived: false,
            },
        )
        .await
        else {
            panic!("Thread page")
        };
        assert_eq!(data[0].status, ThreadStatus::NotLoaded);
        let MethodResult::ThreadStatuses { data } = call(
            &connection,
            703,
            Method::ThreadStatusRead {
                thread_ids: vec![id.clone(); 64],
            },
        )
        .await
        else {
            panic!("Expected statuses")
        };
        assert_eq!(data.len(), 64);
        for row in data {
            let status = row.unwrap();
            assert_eq!(status.thread_id, id);
            assert_eq!(status.status, ThreadStatus::NotLoaded);
        }
        for thread_ids in [vec![], vec![id.clone(); 65]] {
            let response = connection
                .handle_request(Request {
                    jsonrpc: JsonRpcVersion::V2,
                    id: RequestId::Integer(704),
                    call: Method::ThreadStatusRead { thread_ids },
                })
                .await;
            assert!(matches!(
                response,
                Response::Failure(Failure {
                    error: RpcError {
                        data: Some(ErrorData::InvalidParams),
                        ..
                    },
                    ..
                })
            ));
        }
        let MethodResult::LoadedThreads { data, .. } = call(
            &connection,
            702,
            Method::ThreadLoadedList {
                offset: 0,
                limit: 64,
            },
        )
        .await
        else {
            panic!("resident page")
        };
        assert_eq!(
            data,
            [] as [crate::app_server::thread_status::ThreadStatusEntry; 0]
        );
        assert!(f.manager.is_empty());
        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
        assert_eq!(
            f.manager
                .probe(&id)
                .compositions
                .load(std::sync::atomic::Ordering::SeqCst),
            0
        );
        let managed = f.load(0).await.unwrap().unwrap();
        let idle = next_status(&connection, &id, &ThreadStatus::Idle).await;
        assert_eq!(connection.attachment_counts(), (0, 0));
        assert_eq!(read(&connection, &id).await.status, ThreadStatus::Idle);
        let runtime = managed.inspect_runtime().unwrap();
        runtime.submit_inbound(input("status work")).await.unwrap();
        f.gates[0].wait_entered().await;
        let active = ThreadStatus::Active {
            active_flags: vec![],
        };
        let running = next_status(&connection, &id, &active).await;
        assert!(running.revision > idle.revision);
        assert_eq!(read(&connection, &id).await.status, active);
        let mut changes = f.manager.status_notifications();
        for _ in 0..20 {
            assert_eq!(read(&connection, &id).await.status, active);
        }
        assert!(
            matches!(
                changes.try_recv(),
                Err(tokio::sync::broadcast::error::TryRecvError::Empty)
            ),
            "identical reads and provider deltas do not publish status changes"
        );
        let done = runtime.settlement_signal().notified();
        f.gates[0].release();
        done.await;
        let settled = next_status(&connection, &id, &ThreadStatus::Idle).await;
        assert!(settled.revision > running.revision);
        let session = &f.sessions[0];
        f.manager
            .configuration_host(&session.id)
            .unwrap()
            .projection_settled()
            .await;
        let browsers = std::array::from_fn::<_, 4, _>(|_| AppServerConnection::new(f.host.clone()));
        futures_util::future::join_all(browsers.iter().map(initialize)).await;
        for result in futures_util::future::join_all(browsers.iter().map(|browser| {
            call(
                browser,
                800,
                Method::SessionRead {
                    session_id: session.id.clone(),
                    browse: true,
                },
            )
        }))
        .await
        {
            assert!(matches!(
                result,
                MethodResult::Session {
                    idle_history_generation: Some(_),
                    ..
                }
            ));
        }
        for browser in browsers {
            assert_eq!(browser.attachment_counts(), (0, 0));
        }
        assert_eq!(connection.attachment_counts(), (0, 0));
        drop(connection);
        drop(runtime);
        drop(managed);
        f.manager.unload(&id).await.unwrap();
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let cold = read(&connection, &id).await;
        assert_eq!(cold.status, ThreadStatus::NotLoaded);
        assert!(cold.status_revision > settled.revision);
        assert_eq!(connection.attachment_counts(), (0, 0));
        let restored = f.load(0).await.unwrap().unwrap();
        let restored_status = read(&connection, &id).await;
        assert_eq!(restored_status.status, ThreadStatus::Idle);
        assert_ne!(
            restored_status.runtime_incarnation,
            settled.runtime_incarnation
        );
        assert!(restored_status.status_revision > cold.status_revision);
        drop(restored);
        f.manager.unload(&id).await.unwrap();
        assert!(
            f.manager.is_empty(),
            "lightweight observation does not pin residency"
        );
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thread_status_native_fault_is_absorbing_and_cannot_be_cleared_by_reads() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let id = f.id(0).await;
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let managed = f.load(0).await.unwrap().unwrap();
        let runtime = managed.inspect_runtime().unwrap();
        assert_eq!(read(&connection, &id).await.status, ThreadStatus::Idle);
        runtime.force_durability_failure_for_test(
            rustx_transcript::runtime::types::DurableOperation::BackgroundTerminalPublication,
            "settlement storage failed",
        );
        next_status(&connection, &id, &ThreadStatus::SystemError).await;
        for _ in 0..3 {
            assert_eq!(
                read(&connection, &id).await.status,
                ThreadStatus::SystemError
            );
        }
        assert!(
            f.manager.unload(&id).await.is_err(),
            "the semantic fault is reported even when physical retirement succeeds"
        );
        assert_eq!(
            read(&connection, &id).await.status,
            ThreadStatus::NotLoaded,
            "proven physical retirement releases residency despite the failed Turn/runtime outcome"
        );
        let restored = f.load(0).await.unwrap().unwrap();
        assert_eq!(
            read(&connection, &id).await.status,
            ThreadStatus::Idle,
            "native recomposition owns a fresh healthy frontier"
        );
        drop(restored);
        f.close().await;
        drop(runtime);
        drop(managed);
        drop(connection);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thread_status_busy_metadata_lock_recovers_without_a_semantic_wake() {
    for source in 0..4 {
        bounded(async {
        use crate::runtime::driver::Gate;
        use crate::local_runtime::session_runtime_manager::status::ThreadStatusEvent;
        let f = Fixture::with_session_count(None, 1).await;
        let id = f.id(0).await;
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let probe = f.manager.probe(&id);
        probe.status_before_wait.arm();
        let managed = f.load(0).await.unwrap().unwrap();
        probe.status_before_wait.entered().await;
        let before = next_status(&connection, &id, &ThreadStatus::Idle).await;
        let mut changes = f.manager.status_notifications();
        let gate = std::sync::Arc::new(Gate::default());
        let release = gate.arm_scoped();
        let holding = gate.clone();
        let native = managed.inspect_runtime().unwrap();
        let resident = {
            let registry=f.manager.registry.0.lock().unwrap();
            let Some(crate::local_runtime::session_runtime_manager::Entry::Loaded(resident))=registry.entries.get(&id) else {panic!("resident");};
            resident.clone()
        };
        let held = tokio::task::spawn_blocking(move || match source {
            0=>native.tool_runtime().background().with_activity_lock_for_test(|| holding.enter()),
            1=>native.with_activity_coordinator_lock_for_test(|| holding.enter()),
            2=>{let guard=resident.status_read.blocking_lock();holding.enter();drop(guard);},
            3=>{let guard=resident.composition.lock().unwrap();holding.enter();drop(guard);},
            _=>unreachable!(),
        });
        super::super::gate_entered(&gate).await;
        let unavailable=connection.handle_request(Request {jsonrpc:JsonRpcVersion::V2,id:RequestId::Integer(704),call:Method::ThreadRead {thread_id:id.clone()}}).await;
        assert!(matches!(unavailable,Response::Failure(Failure {error:RpcError {data:Some(ErrorData::ObservationUnavailable {..}),..},..})));
        loop {
            if matches!(changes.recv().await.unwrap(),ThreadStatusEvent::ResyncRequired) {break;}
        }
        let MethodResult::Sessions {sessions,..} = call(&connection,703,Method::SessionList {query:None,offset:0,limit:32}).await else {panic!("metadata page");};
        assert_eq!(sessions.len(),1);
        assert_eq!(sessions[0].thread_id,id);
        assert!(sessions[0].thread_status.is_none());
        assert_eq!(connection.attachment_counts(),(0,0));
        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
        drop(release);
        held.await.unwrap();
        probe.status_before_wait.release();
        loop {
            if let ThreadStatusEvent::Changed(status)=changes.recv().await.unwrap()
                && status.thread_id==id
                && status.status==crate::local_runtime::session_runtime_manager::status::ThreadRuntimeStatus::Idle {
                assert!(status.revision>before.revision);
                break;
            }
        }
        assert_eq!(read(&connection,&id).await.status,ThreadStatus::Idle);
        drop(managed);
        f.close().await;
    }).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thread_status_after_rename_waits_for_an_in_progress_observation() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let id = f.id(0).await;
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        let managed = f.load(0).await.unwrap().unwrap();
        let resident = managed.resident.upgrade().unwrap();
        let reading = resident.status_read.lock().await;
        let rename = call(
            &connection,
            705,
            Method::ThreadName {
                thread_id: id.clone(),
                name: Some("Committed".into()),
            },
        );
        tokio::pin!(rename);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut rename)
                .await
                .is_err()
        );
        drop(reading);
        let MethodResult::Thread { thread } = rename.await else {
            panic!("rename")
        };
        assert_eq!(thread.id, id);
        assert_eq!(thread.name.as_deref(), Some("Committed"));
        assert_eq!(thread.status, ThreadStatus::Idle);
        drop(resident);
        drop(managed);
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unload_waits_for_native_status_recovery_to_release_the_writer() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let id = f.id(0).await;
        let probe = f.manager.probe(&id);
        probe.status_before_wait.arm();
        let managed = f.load(0).await.unwrap().unwrap();
        probe.status_before_wait.entered().await;
        probe.status_before_recovery.arm();
        let weak = managed.inspect_runtime().unwrap().weak_inner();
        let resident = managed.resident.upgrade().unwrap();
        let status_read = resident.status_read.lock().await;

        assert!(matches!(
            f.manager.thread_statuses(vec![id.clone()]).await,
            Err(
                crate::local_runtime::session_runtime_manager::RuntimeManagerError::Client(
                    crate::session_view::types::ViewError::ObservationUnavailable { .. }
                )
            )
        ));
        probe.status_before_wait.release();
        probe.status_before_recovery.entered().await;

        let recovery = &probe.status_recovery_holding_runtime;
        let release = recovery.arm_scoped();
        drop(status_read);
        drop(resident);
        probe.status_before_recovery.release();
        super::super::gate_entered(recovery).await;

        let mut draining = probe.draining_status.subscribe();
        let owner = f.manager.clone();
        let thread = id.clone();
        let mut unloading = tokio::spawn(async move { owner.unload(&thread).await });
        tokio::select! {
            result = &mut unloading => panic!("retired with a native status owner: {result:?}"),
            waiting = draining.wait_for(|waiting| *waiting) => { waiting.unwrap(); }
        }
        assert!(weak.upgrade().is_some());
        drop(release);
        unloading.await.unwrap().unwrap();
        assert!(weak.upgrade().is_none());
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn archive_idle_probe_never_holds_registry_while_another_thread_is_observed() {
    bounded(async {
        use crate::runtime::driver::Gate;
        let f = Fixture::with_session_count(None, 2).await;
        let a_id = f.id(0).await;
        let b_id = f.id(1).await;
        let probe = f.manager.probe(&a_id);
        probe.status_before_recovery.arm();
        let a = f.load(0).await.unwrap().unwrap();
        let b = f.load(1).await.unwrap().unwrap();
        let connection = AppServerConnection::new(f.host.clone());
        initialize(&connection).await;
        assert_eq!(read(&connection, &a_id).await.status, ThreadStatus::Idle);
        assert_eq!(read(&connection, &b_id).await.status, ThreadStatus::Idle);

        let native = a.inspect_runtime().unwrap();
        let admission = std::sync::Arc::new(Gate::default());
        native.install_admission_gate(admission.clone());
        let release_admission = admission.arm_scoped();
        native.wake_admission_for_test();
        super::super::gate_entered(&admission).await;
        probe.before_shutdown.arm();
        let gate = std::sync::Arc::new(Gate::default());
        let release_native = gate.arm_scoped();
        let holding = gate.clone();
        let held = tokio::task::spawn_blocking(move || {
            native.with_activity_coordinator_lock_for_test(|| holding.enter());
        });
        super::super::gate_entered(&gate).await;
        let release_archive = probe.archive_before_idle.arm_scoped();
        let manager = f.manager.clone();
        let id = a_id.clone();
        let archiving = tokio::spawn(async move { manager.archive_thread(id, true).await });
        super::super::gate_entered(&probe.archive_before_idle).await;

        assert_eq!(read(&connection, &b_id).await.status, ThreadStatus::Idle);
        let MethodResult::Sessions { sessions, .. } = call(
            &connection,
            705,
            Method::SessionList {
                query: None,
                offset: 0,
                limit: 32,
            },
        )
        .await
        else {
            panic!("Session metadata page");
        };
        assert_eq!(sessions.len(), 2);
        assert!(
            sessions
                .iter()
                .find(|row| row.thread_id == a_id)
                .unwrap()
                .thread_status
                .is_none()
        );
        assert_eq!(
            sessions
                .iter()
                .find(|row| row.thread_id == b_id)
                .unwrap()
                .thread_status
                .as_ref()
                .unwrap()
                .status,
            ThreadStatus::Idle
        );
        assert!(!archiving.is_finished());
        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
        probe.status_before_recovery.entered().await;
        drop(release_native);
        held.await.unwrap();
        drop(release_archive);
        probe.before_shutdown.entered().await;
        drop(release_admission);
        probe.status_before_recovery.release();
        probe.before_shutdown.release();
        assert!(archiving.await.unwrap().unwrap().archived);
        assert_eq!(read(&connection, &b_id).await.status, ThreadStatus::Idle);
        drop((a, b));
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn archive_rechecks_the_exact_resident_and_native_admission_epoch() {
    for competitor in 0..3 {
        bounded(async {
            let f = Fixture::with_session_count(None, 1).await;
            let id = f.id(0).await;
            let a = f.load(0).await.unwrap().unwrap();
            let probe = f.manager.probe(&id);
            let release = probe.archive_before_claim.arm_scoped();
            let manager = f.manager.clone();
            let archiving_id = id.clone();
            let archiving =
                tokio::spawn(async move { manager.archive_thread(archiving_id, true).await });
            super::super::gate_entered(&probe.archive_before_claim).await;
            let replacement = if competitor == 2 {
                f.manager.unload(&id).await.unwrap();
                Some(f.load(0).await.unwrap().unwrap())
            } else if competitor == 0 {
                a.client()
                    .submit_inbound(input("archive epoch competitor"))
                    .await
                    .unwrap();
                f.gates[0].wait_entered().await;
                None
            } else {
                let native = a.inspect_runtime().unwrap();
                let lifecycle = native.lifecycle_for_test();
                let previous = lifecycle.idle_epoch().unwrap();
                drop(lifecycle.try_enter_running().unwrap());
                lifecycle.wait_for_no_active_operations().await;
                assert!(lifecycle.idle_epoch().unwrap() > previous);
                assert!(!native.has_current_attempt());
                None
            };
            drop(release);
            let failure = archiving.await.unwrap().unwrap_err().to_string();
            assert!(
                failure.contains(if competitor == 2 {
                    "residency changed"
                } else {
                    "admission changed"
                }),
                "{failure}"
            );
            assert!(!f.manager.sessions.thread(&id).await.unwrap().archived);
            assert_eq!(f.manager.residency(&id), ResidencyState::Loaded);
            f.gates[0].release();
            drop((a, replacement));
            f.close().await;
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thread_status_churn_does_not_wake_or_recapture_other_residents() {
    use std::sync::atomic::Ordering::SeqCst;

    bounded(async {
        let f = Fixture::with_session_count(None, 51).await;
        let target = f.id(50).await;
        let target_probe = f.manager.probe(&target);
        let mut quiet = Vec::new();
        let mut retired = 0;
        for count in [1, 20, 50] {
            while quiet.len() < count {
                let index = quiet.len();
                let probe = f.manager.probe(&f.id(index).await);
                f.load(index).await.unwrap().unwrap();
                probe.status_before_wait.entered().await;
                quiet.push(probe);
            }
            let counters = || {
                quiet
                    .iter()
                    .map(|probe| {
                        (
                            probe.status_wakes.load(SeqCst),
                            probe.status_captures.load(SeqCst),
                            *probe.status_exits.borrow(),
                        )
                    })
                    .collect::<Vec<_>>()
            };
            let before = counters();
            for _ in 0..10 {
                target_probe.status_before_wait.arm();
                let (first, second) = tokio::join!(f.load(50), f.load(50));
                let first = first.unwrap().unwrap();
                let second = second.unwrap().unwrap();
                assert_eq!(first.incarnation_id(), second.incarnation_id());
                target_probe.status_before_wait.entered().await;
                target_probe.status_before_wait.release();
                f.manager.unload(&target).await.unwrap();
                retired += 1;
                target_probe
                    .status_exits
                    .subscribe()
                    .wait_for(|&n| n == retired)
                    .await
                    .unwrap();
            }
            assert_eq!(counters(), before, "{count} quiet residents");
        }
        assert_eq!(f.provider.attempt_count(), 0);
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thread_status_retired_observer_cannot_follow_a_replacement() {
    use crate::local_runtime::session_runtime_manager::status::{
        ThreadRuntimeStatus, ThreadStatusEvent,
    };
    use std::sync::atomic::Ordering::SeqCst;

    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let id = f.id(0).await;
        let probe = f.manager.probe(&id);
        let mut changes = f.manager.status_notifications();
        probe.fail_compose_once.store(true, SeqCst);
        assert!(f.load(0).await.unwrap().is_err());
        probe.status_before_wait.arm();
        let old = f.load(0).await.unwrap().unwrap();
        let retained = old.inspect_runtime().unwrap();
        probe.status_before_wait.entered().await;
        f.manager.unload(&id).await.unwrap();
        let new = f.load(0).await.unwrap().unwrap();
        assert_ne!(old.incarnation_id(), new.incarnation_id());
        probe.status_before_wait.parked(2).await;
        probe.status_before_wait.release();
        probe
            .status_exits
            .subscribe()
            .wait_for(|&n| n == 1)
            .await
            .unwrap();
        drop(retained);
        let mut last = None;
        let mut next = async || {
            let mut resync = false;
            loop {
                match changes.recv().await.unwrap() {
                    ThreadStatusEvent::ResyncRequired => resync = true,
                    ThreadStatusEvent::Changed(status) => {
                        assert_eq!(status.thread_id, id);
                        let observed = (status.status, status.incarnation);
                        if resync && last == Some(observed) {
                            resync = false;
                            continue;
                        }
                        last = Some(observed);
                        break observed;
                    }
                }
            }
        };
        let transition = ThreadRuntimeStatus::Active {
            approval: false,
            user_input: false,
        };
        let old_id = Some(old.incarnation_id());
        let new_id = Some(new.incarnation_id());
        for expected in [
            (transition, None),
            (ThreadRuntimeStatus::NotLoaded, None),
            (transition, None),
            (ThreadRuntimeStatus::Idle, old_id),
            (transition, old_id),
            (ThreadRuntimeStatus::NotLoaded, None),
            (transition, None),
            (ThreadRuntimeStatus::Idle, new_id),
        ] {
            assert_eq!(next().await, expected);
        }
        new.inspect_runtime().unwrap().fail_residency_settlement();
        assert_eq!(next().await, (ThreadRuntimeStatus::SystemError, new_id));
        assert!(f.manager.unload(&id).await.is_err());
        assert_eq!(next().await, (transition, new_id));
        assert_eq!(next().await, (ThreadRuntimeStatus::SystemError, new_id));
        probe
            .status_exits
            .subscribe()
            .wait_for(|&n| n == 2)
            .await
            .unwrap();
        assert!(changes.is_empty());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thread_status_sample_finishing_during_retirement_cannot_publish_idle() {
    use crate::local_runtime::session_runtime_manager::status::{
        ThreadRuntimeStatus, ThreadStatusEvent,
    };

    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let id = f.id(0).await;
        let probe = f.manager.probe(&id);
        let release = probe.status_before_publish.arm_scoped();
        let managed = f.load(0).await.unwrap().unwrap();
        let mut events = f.manager.status_notifications();
        super::super::gate_entered(&probe.status_before_publish).await;
        let unloading = f.manager.unload(&id);
        tokio::pin!(unloading);
        let first = tokio::select! {
            result = &mut unloading => panic!("retired before the sample finished: {result:?}"),
            event = events.recv() => event.unwrap(),
        };
        let ThreadStatusEvent::Changed(retiring) = first else {
            panic!("missing retirement")
        };
        assert_eq!(retiring.incarnation, Some(managed.incarnation_id()));
        assert!(matches!(
            retiring.status,
            ThreadRuntimeStatus::Active { .. }
        ));
        drop(release);
        unloading.await.unwrap();
        let ThreadStatusEvent::Changed(removed) = events.recv().await.unwrap() else {
            panic!("missing removal")
        };
        assert_eq!(removed.status, ThreadRuntimeStatus::NotLoaded);
        assert_eq!(removed.incarnation, None);
        f.close().await;
    })
    .await;
}

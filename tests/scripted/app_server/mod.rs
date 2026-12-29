#![allow(clippy::too_many_lines)]
#[path = "../../support/app_server_conformance.rs"]
mod app_server_conformance;
mod authentication;
mod compaction_ownership;
mod configuration;
#[cfg(feature = "mcp-fixture")]
pub(crate) use configuration::reconcile_waiting_for_client_does_not_retain_the_unloaded_writer;
mod inbound_model;
#[cfg(unix)]
mod job_wait_ownership;
mod model_owner;
mod model_selection;
mod model_selection_noop;
pub(crate) mod protocol;
mod residency_policy;
mod source_repair;
mod startup_measurements;
pub(crate) mod transports;
use super::*;
use crate::events::types::RuntimeEvent;
use crate::local_runtime::configuration::SessionConfigInput;
use crate::local_runtime::launch::{self, HostEnvironment, LaunchRequest};
use crate::local_runtime::session::{SessionPersistentState, SessionSnapshot};
use crate::message::types::UserContentBlock;
use crate::scripted_suites::common::{FixtureReply, FixtureServer, HeaderGate};
use std::sync::atomic::{AtomicUsize, Ordering};
mod deletion;
mod fixture;
mod load;
mod replacement;
mod schedule;
#[cfg(target_os = "linux")]
mod schedule_benchmark;
mod session_claim;
mod session_title;
mod workflow_run_snapshot;
use crate::scripted_suites::support::runtime_client_conformance::text as input;
use fixture::{Fixture, FixturePhase, bounded, events, gate_entered};

#[derive(Debug)]
pub(super) struct AsyncGate {
    entered: watch::Sender<bool>,
    parked: watch::Sender<usize>,
    release: watch::Sender<bool>,
}

impl Default for AsyncGate {
    fn default() -> Self {
        Self {
            entered: watch::channel(false).0,
            parked: watch::channel(0).0,
            release: watch::channel(true).0,
        }
    }
}

impl AsyncGate {
    fn arm(&self) {
        self.entered.send_replace(false);
        self.release.send_replace(false);
    }
    pub(super) async fn park(&self) {
        struct Leave<'a>(&'a watch::Sender<usize>);
        impl Drop for Leave<'_> {
            fn drop(&mut self) {
                self.0.send_modify(|parked| *parked -= 1);
            }
        }
        self.parked.send_modify(|parked| *parked += 1);
        let _leave = Leave(&self.parked);
        self.entered.send_replace(true);
        self.release.subscribe().wait_for(|v| *v).await.unwrap();
    }
    pub(super) async fn park_when_pending<F: Future>(&self, wait: F) -> F::Output {
        tokio::pin!(wait);
        if let std::task::Poll::Ready(value) = futures_util::poll!(&mut wait) {
            return value;
        }
        self.park().await;
        wait.await
    }
    pub(super) fn park_first_blocking(&self) {
        if *self.release.borrow() || *self.entered.borrow() {
            return;
        }
        tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(self.park()));
    }
    async fn entered(&self) {
        self.entered.subscribe().wait_for(|v| *v).await.unwrap();
    }
    async fn parked(&self, count: usize) {
        self.parked
            .subscribe()
            .wait_for(|parked| *parked == count)
            .await
            .unwrap();
    }
    fn parked_now(&self) -> usize {
        *self.parked.borrow()
    }
    fn release(&self) {
        self.release.send_replace(true);
    }
}

#[derive(Debug)]
pub(super) struct Probe {
    pub(super) schedule_native_read: AsyncGate,
    pub(super) schedule_writer_busy: watch::Sender<bool>,
    pub(super) schedule_read_return: AsyncGate,
    pub(super) pause_schedule_read_return: std::sync::atomic::AtomicBool,
    pub(super) storage_joined: watch::Sender<usize>,
    pub(super) fail_storage_accept_once: std::sync::atomic::AtomicBool,
    pub(super) fail_storage_close_once: std::sync::atomic::AtomicBool,
    pub(super) panic_storage_once: std::sync::atomic::AtomicBool,
    pub(super) storage_registered: AsyncGate,
    pub(super) storage_before_open: AsyncGate,
    pub(super) storage_before_commit: AsyncGate,
    pub(super) storage_after_commit: AsyncGate,
    pub(super) storage_before_close: AsyncGate,
    pub(super) storage_after_release: AsyncGate,

    pub(super) configuration_preparations: AtomicUsize,
    pub(super) fail_configuration_once: std::sync::atomic::AtomicBool,
    pub(super) before_configuration_prepare: AsyncGate,
    pub(super) before_configuration_publish: AsyncGate,
    pub(super) before_catalog_publication: AsyncGate,
    pub(super) idle_before_claim: Arc<crate::runtime::conversation_runtime::Gate>,
    pub(super) idle_after_claim: Arc<crate::runtime::conversation_runtime::Gate>,
    pub(super) archive_before_idle: Arc<crate::runtime::conversation_runtime::Gate>,
    pub(super) archive_before_claim: Arc<crate::runtime::conversation_runtime::Gate>,
    pub(super) status_before_recovery: AsyncGate,
    pub(super) peer_answer_ready: AsyncGate,
    pub(super) status_before_publish: Arc<crate::runtime::conversation_runtime::Gate>,
    pub(super) status_before_wait: AsyncGate,
    pub(super) status_captures: AtomicUsize,
    pub(super) status_wakes: AtomicUsize,
    pub(super) status_exits: watch::Sender<usize>,
    pub(super) status_recovery_holding_runtime: Arc<crate::runtime::conversation_runtime::Gate>,
    pub(super) draining_status: watch::Sender<bool>,
    pub(super) activation: Mutex<Option<Arc<crate::runtime::conversation_runtime::Gate>>>,
    pub(super) catalog_observer_start:
        Mutex<Option<Arc<crate::runtime::conversation_runtime::Gate>>>,
    pub(super) initialization_admission:
        Mutex<Option<Arc<crate::runtime::conversation_runtime::Gate>>>,
    pub(super) compositions: AtomicUsize,
    pub(super) acquisitions: AtomicUsize,
    pub(super) before_allocation: AsyncGate,
    pub(super) before_load_registration: AsyncGate,
    pub(super) before_submission_registration: AsyncGate,
    pub(super) after_writer_transfer: AsyncGate,
    pub(super) joined: watch::Sender<usize>,
    pub(super) unloads_joined: watch::Sender<usize>,
    pub(super) fail_compose_once: std::sync::atomic::AtomicBool,
    pub(super) panic_once: std::sync::atomic::AtomicBool,
    pub(super) before_compose: AsyncGate,
    pub(super) before_recovery_inspection: AsyncGate,
    pub(super) before_prepared_admission: AsyncGate,
    pub(super) before_resident_publication: AsyncGate,
    pub(super) after_delete_fence: AsyncGate,
    pub(super) before_shutdown: AsyncGate,
    pub(super) fleet_writer: Arc<crate::runtime::conversation_runtime::Gate>,
    pub(super) before_operation: AsyncGate,
    pub(super) draining_operations: watch::Sender<bool>,
}

impl Default for Probe {
    fn default() -> Self {
        Self {
            schedule_native_read: AsyncGate::default(),
            schedule_writer_busy: watch::channel(false).0,
            schedule_read_return: AsyncGate::default(),
            pause_schedule_read_return: std::sync::atomic::AtomicBool::new(false),
            storage_joined: watch::channel(0).0,
            fail_storage_accept_once: std::sync::atomic::AtomicBool::new(false),
            fail_storage_close_once: std::sync::atomic::AtomicBool::new(false),
            panic_storage_once: std::sync::atomic::AtomicBool::new(false),
            storage_registered: AsyncGate::default(),
            storage_before_open: AsyncGate::default(),
            storage_before_commit: AsyncGate::default(),
            storage_after_commit: AsyncGate::default(),
            storage_before_close: AsyncGate::default(),
            storage_after_release: AsyncGate::default(),

            configuration_preparations: AtomicUsize::new(0),
            fail_configuration_once: std::sync::atomic::AtomicBool::new(false),
            before_configuration_prepare: AsyncGate::default(),
            before_configuration_publish: AsyncGate::default(),
            before_catalog_publication: AsyncGate::default(),
            idle_before_claim: Arc::default(),
            idle_after_claim: Arc::default(),
            archive_before_idle: Arc::default(),
            archive_before_claim: Arc::default(),
            status_before_recovery: AsyncGate::default(),
            peer_answer_ready: AsyncGate::default(),
            status_before_publish: Arc::default(),
            status_before_wait: AsyncGate::default(),
            status_captures: AtomicUsize::new(0),
            status_wakes: AtomicUsize::new(0),
            status_exits: watch::channel(0).0,
            status_recovery_holding_runtime: Arc::default(),
            draining_status: watch::channel(false).0,
            activation: Mutex::new(None),
            catalog_observer_start: Mutex::new(None),
            initialization_admission: Mutex::new(None),
            compositions: AtomicUsize::new(0),
            acquisitions: AtomicUsize::new(0),
            before_allocation: AsyncGate::default(),
            before_load_registration: AsyncGate::default(),
            before_submission_registration: AsyncGate::default(),
            after_writer_transfer: AsyncGate::default(),
            joined: watch::channel(0).0,
            unloads_joined: watch::channel(0).0,
            fail_compose_once: std::sync::atomic::AtomicBool::new(false),
            panic_once: std::sync::atomic::AtomicBool::new(false),
            before_compose: AsyncGate::default(),
            before_recovery_inspection: AsyncGate::default(),
            before_prepared_admission: AsyncGate::default(),
            before_resident_publication: AsyncGate::default(),
            after_delete_fence: AsyncGate::default(),
            before_shutdown: AsyncGate::default(),
            fleet_writer: Arc::default(),
            before_operation: AsyncGate::default(),
            draining_operations: watch::channel(false).0,
        }
    }
}

impl Probe {
    async fn joined(&self, count: usize) {
        self.joined
            .subscribe()
            .wait_for(|n| *n >= count)
            .await
            .unwrap();
    }
}

async fn initialization_cancelled(fixture: &Fixture, id: &ConversationId) {
    let cancellation = {
        let registry = fixture.manager.registry.0.lock().unwrap();
        match &registry.entries[id] {
            Entry::Loading(flight) | Entry::Unloading { flight, .. } => {
                flight.initialization.cancellation.clone()
            }
            Entry::Loaded(_) | Entry::StorageOnly(_) => {
                panic!("initialization cancellation remains behind the held gate")
            }
        }
    };
    cancellation.cancelled().await;
}

fn unload_task(
    f: &Fixture,
    id: ConversationId,
) -> tokio::task::JoinHandle<Result<(), RuntimeManagerError>> {
    let manager = f.manager.clone();
    tokio::spawn(async move { manager.unload(&id).await })
}

fn replace_task(
    f: &Fixture,
    index: usize,
) -> tokio::task::JoinHandle<Result<Arc<ManagedRuntime>, RuntimeManagerError>> {
    let manager = f.manager.clone();
    let session = f.sessions[index].id.clone();
    tokio::spawn(async move { manager.replace(&session, None).await })
}

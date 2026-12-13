//! Finite manager-owned storage flights, separate from runtime residency.
use super::super::session::{SessionId, SessionNodeId};
use super::super::session_controller::SessionAccess;
use super::{
    Entry, Flight, ManagedRuntime, Outcome, RuntimeManagerError, SessionRuntimeManager, error,
};
use crate::durable::SqliteConversationStore;
use crate::scheduler::{
    ScheduleAdmission, ScheduleBinding, ScheduleCommand, ScheduleCommandAuthority,
    ScheduleCommandResult, ScheduleContext, ScheduleId, ScheduleOperation, ScheduleOperationResult,
    SchedulePreparation, ScheduleValue, SchedulerStore, SchedulerStoreError,
};
#[cfg(test)]
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

// Scan reads repeat the same large SQLite schema initialization. Keep ordinary
// scan reads on one stable OS thread for allocator and cache locality; a backup
// thread preserves progress when a native read remains physically active after
// its scan budget expires. If both lane threads still own physical tails, the
// final fallback is the ordinary blocking pool: losing cache locality in that
// degenerate state is preferable to starving every healthy source.
type ScanReadJob = Box<dyn FnOnce(Option<&std::sync::atomic::AtomicBool>) + Send>;

struct ScanReadWorker {
    sender: Option<std::sync::mpsc::Sender<ScanReadJob>>,
    active: Arc<std::sync::atomic::AtomicBool>,
}
impl ScanReadWorker {
    fn spawn(index: usize) -> Self {
        let (sender, receiver) = std::sync::mpsc::channel::<ScanReadJob>();
        let active = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_active = active.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("rustx-scan-read-{index}"))
            .spawn(move || {
                while let Ok(job) = receiver.recv() {
                    job(Some(&worker_active));
                    // Do not clear the flag here: publishing a reply can overlap
                    // with a newer submit that has already claimed this worker.
                }
            })
            .is_ok();
        Self {
            sender: spawned.then_some(sender),
            active,
        }
    }

    fn claim(&self) -> bool {
        self.sender.is_some() && !self.active.swap(true, std::sync::atomic::Ordering::SeqCst)
    }
}

#[derive(Clone)]
pub(super) struct ScheduleScanReadLane {
    primary: Arc<ScanReadWorker>,
    backup: Arc<ScanReadWorker>,
}
impl ScheduleScanReadLane {
    pub(super) fn new() -> Self {
        Self {
            primary: Arc::new(ScanReadWorker::spawn(0)),
            backup: Arc::new(ScanReadWorker::spawn(1)),
        }
    }

    fn submit<T>(
        &self,
        work: impl FnOnce() -> Result<T, RuntimeManagerError> + Send + 'static,
    ) -> tokio::sync::oneshot::Receiver<Result<T, RuntimeManagerError>>
    where
        T: Send + 'static,
    {
        let (reply, receiver) = tokio::sync::oneshot::channel();
        let job: ScanReadJob = Box::new(move |lane_active| {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                .unwrap_or_else(|_| Err(error("Scheduler scan read worker panicked")));
            if let Some(active) = lane_active {
                active.store(false, std::sync::atomic::Ordering::SeqCst);
            }
            let _ = reply.send(outcome);
        });
        let mut overflow = job;
        for worker in [&self.primary, &self.backup] {
            if !worker.claim() {
                continue;
            }
            match worker
                .sender
                .as_ref()
                .expect("claimed scan read worker")
                .send(overflow)
            {
                Ok(()) => return receiver,
                Err(returned) => {
                    // The receiver is gone. Keeping the claim set makes this
                    // dead worker permanently unavailable instead of retrying it
                    // on every later scan read.
                    overflow = returned.0;
                }
            }
        }
        tokio::task::spawn_blocking(move || overflow(None));
        receiver
    }
}

#[derive(Debug)]
pub(super) struct StorageFlight {
    pub(super) binding: ScheduleBinding,
    pub(super) retirement: Arc<Flight>,
    result: watch::Sender<Option<Result<ScheduleOperationResult, RuntimeManagerError>>>,
    resources: Mutex<StorageResources>,
}
#[derive(Debug, Default)]
struct StorageResources {
    store: Option<SqliteConversationStore>,
    access: Option<SessionAccess>,
}
impl StorageFlight {
    fn new(binding: ScheduleBinding) -> Arc<Self> {
        Arc::new(Self {
            binding,
            retirement: Flight::new(),
            result: watch::channel(None).0,
            resources: Mutex::default(),
        })
    }
    async fn result(&self) -> Result<ScheduleOperationResult, RuntimeManagerError> {
        self.result
            .subscribe()
            .wait_for(Option::is_some)
            .await
            .expect("storage owns sender")
            .as_ref()
            .expect("storage completed")
            .clone()
    }
}
enum Selection {
    Hot(Arc<ManagedRuntime>),
    Wait(Arc<Flight>),
    Cold(Arc<StorageFlight>),
}
struct CommitPermit(watch::Sender<usize>);
impl Drop for CommitPermit {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n -= 1);
    }
}
impl SessionRuntimeManager {
    pub(crate) async fn scheduled_workflow_recovery(
        &self,
        session: &SessionId,
        node: &SessionNodeId,
        id: crate::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId,
        after: u64,
        limit: u32,
    ) -> Result<
        Option<crate::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowRecovery>,
        RuntimeManagerError,
    > {
        match self
            .schedule_operation(
                session,
                node,
                ScheduleOperation::WorkflowRecovery { id, after, limit },
            )
            .await?
        {
            ScheduleOperationResult::WorkflowRecovery(view) => Ok(view),
            _ => unreachable!("typed Workflow recovery"),
        }
    }
    pub(crate) async fn cancel_scheduled_workflow(
        &self,
        session: &SessionId,
        node: &SessionNodeId,
        id: crate::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId,
    ) -> Result<
        Option<crate::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowRecovery>,
        RuntimeManagerError,
    > {
        match self
            .schedule_operation(session, node, ScheduleOperation::WorkflowCancel { id })
            .await?
        {
            ScheduleOperationResult::WorkflowRecovery(view) => Ok(view),
            _ => unreachable!("typed Workflow cancel"),
        }
    }
    pub(crate) async fn reconcile_scheduled_workflow(
        &self,
        session: &SessionId,
        node: &SessionNodeId,
        id: crate::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId,
        after: u64,
        limit: u32,
    ) -> Result<
        Option<crate::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowRecovery>,
        RuntimeManagerError,
    > {
        match self
            .schedule_operation(
                session,
                node,
                ScheduleOperation::WorkflowReconcile { id, after, limit },
            )
            .await?
        {
            ScheduleOperationResult::WorkflowRecovery(view) => Ok(view),
            _ => unreachable!("typed Workflow reconcile"),
        }
    }

    /// Keep file I/O and recurrence evaluation off the Session executor. A
    /// dropped response does not release the manager's physical commit permit.
    pub(super) async fn product_schedule<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&SchedulerStore) -> Result<T, SchedulerStoreError> + Send + 'static,
    ) -> Result<T, RuntimeManagerError> {
        let permit = {
            let state = self.registry.0.lock().expect("registry mutex");
            if !state.schedule_open {
                return Err(error("Scheduler admission is closed"));
            }
            state.schedule_commits.send_modify(|n| *n += 1);
            CommitPermit(state.schedule_commits.clone())
        };
        let store = self.scheduler.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            operation(&store).map_err(error)
        })
        .await
        .map_err(error)?
    }

    /// Execute an authenticated user control. Only explicit Workflow selection
    /// needs the live configuration and preparation owner of the invoking node.
    /// # Errors
    /// Missing Session authority, retirement and storage failures are explicit.
    ///
    /// # Panics
    /// Panics if Workflow preparation returns an unexpected operation result
    /// or the runtime registry mutex is poisoned.
    pub async fn schedule_command(
        &self,
        session: &SessionId,
        node: &SessionNodeId,
        command: ScheduleCommand,
    ) -> Result<ScheduleCommandResult, RuntimeManagerError> {
        let target = self
            .sessions
            .resolve_session_target(session, Some(node))
            .await
            .map_err(error)?;
        let binding = ScheduleBinding {
            session_id: session.clone(),
            node_id: target.id,
            conversation_id: target.conversation_id,
        };
        let (settings, workspace_id) = self
            .sessions
            .catalog
            .lock()
            .await
            .schedule_settings(session)
            .map_err(error)?;
        let context = ScheduleContext {
            binding: binding.clone(),
            settings: serde_json::to_value(settings).map_err(error)?,
            workspace_id: workspace_id.map(|id| id.to_string()),
        };
        let request = command.clone();
        let source = binding.clone();
        let preparation = self
            .product_schedule(move |store| {
                store.prepare(&source, &request, &ScheduleCommandAuthority::RuntimeControl)
            })
            .await?;
        let prepared = match preparation {
            SchedulePreparation::Return(result) => return Ok(result),
            SchedulePreparation::Ready => None,
            SchedulePreparation::Resolve { id, arguments } => {
                let runtime = self.load(session, Some(node)).await?;
                let lease = runtime.client().admit_operation()?;
                let source = binding.clone();
                let result = tokio::task::spawn_blocking(move || {
                    lease.schedule_operation(
                        &source,
                        &ScheduleOperation::PrepareWorkflow { id, arguments },
                    )
                })
                .await
                .map_err(error)?;
                match result {
                    Ok(ScheduleOperationResult::Prepared(pin)) => Some(pin),
                    Err(RuntimeManagerError::ScheduleStore(
                        crate::durable::ConversationStoreError::InvalidReference(reason),
                    )) => return Ok(ScheduleCommandResult::Invalid { reason }),
                    Err(failure) => return Err(failure),
                    _ => unreachable!("typed Workflow preparation"),
                }
            }
            SchedulePreparation::Revalidate { pinned, arguments } => {
                match crate::runtime::workflow::scheduled::reprepare_arguments(&pinned, &arguments)
                {
                    Ok(pin) => Some(Box::new(pin)),
                    Err(reason) => return Ok(ScheduleCommandResult::Invalid { reason }),
                }
            }
        };
        let owner = self.clone();
        self.product_schedule(move |store| {
            {
                let state = owner.registry.0.lock().expect("registry mutex");
                if !state.schedule_open || state.retiring_sessions.contains(&binding.session_id) {
                    return Err(SchedulerStoreError::Cancelled);
                }
            }
            let result = store.command(
                &context,
                &command,
                owner.schedule_clock.as_ref(),
                &ScheduleCommandAuthority::RuntimeControl,
                prepared.as_deref(),
                None,
            )?;
            if matches!(
                result,
                ScheduleCommandResult::Applied { .. } | ScheduleCommandResult::Deleted { .. }
            ) {
                owner.schedule_changed.notify_one();
                owner.schedule_catalog_changed.send_modify(|()| {});
            }
            Ok(result)
        })
        .await
    }

    /// Read a definition using the current authenticated Session as entry point.
    /// # Errors
    /// Session resolution or Scheduler storage failed.
    pub async fn schedule_get(
        &self,
        session: &SessionId,
        node: &SessionNodeId,
        id: ScheduleId,
    ) -> Result<Option<ScheduleValue>, RuntimeManagerError> {
        self.sessions
            .resolve_session_target(session, Some(node))
            .await
            .map_err(error)?;
        self.product_schedule(move |store| store.get(&id)).await
    }

    /// Read the current ordered `ProductRoot` page without activating any Agent.
    /// # Errors
    /// Invalid bounds, Session resolution or Scheduler storage failed.
    pub async fn schedule_list(
        &self,
        session: &SessionId,
        node: &SessionNodeId,
        offset: u64,
        limit: u32,
    ) -> Result<Vec<ScheduleValue>, RuntimeManagerError> {
        self.sessions
            .resolve_session_target(session, Some(node))
            .await
            .map_err(error)?;
        self.product_schedule(move |store| {
            store
                .list(None, offset, limit, None, None)
                .map(|page| page.items)
        })
        .await
    }
    /// Explicitly reopen and reconcile a cold store after a required-write failure.
    /// An unproven physical writer must first retire through its existing owner.
    /// # Errors
    /// Active runtimes, retirement, incompatible storage and unresolved writers refuse recovery.
    pub async fn recover_schedule_storage(
        &self,
        session: &SessionId,
        node: &SessionNodeId,
    ) -> Result<crate::scheduler::ScheduleSummary, RuntimeManagerError> {
        match self
            .schedule_operation(session, node, ScheduleOperation::Recover)
            .await?
        {
            ScheduleOperationResult::Summary(summary) => Ok(summary),
            _ => unreachable!("typed recovery"),
        }
    }
    async fn schedule_read(
        &self,
        session: &SessionId,
        node: &SessionNodeId,
        operation: ScheduleOperation,
        scan_lane: bool,
    ) -> Result<ScheduleOperationResult, RuntimeManagerError> {
        let permit = {
            let mut state = self.registry.0.lock().expect("registry mutex");
            if !state.schedule_open || state.retiring_sessions.contains(session) {
                return Err(error("Scheduler admission is closed"));
            }
            if *state.schedule_reads.borrow() >= 64 {
                state.refuse("schedule_read_capacity");
                return Err(error("Scheduler read capacity exhausted"));
            }
            state.schedule_reads.send_modify(|n| *n += 1);
            CommitPermit(state.schedule_reads.clone())
        };
        let deadline = self
            .clock
            .now_millis()
            .saturating_add(super::schedule_driver::READ_MS);
        let work = async {
            let plan = self
                .sessions
                .catalog
                .lock()
                .await
                .plan_schedule_read(session, node, self.sessions.catalog.clone())
                .map_err(error)?;
            let binding = ScheduleBinding {
                session_id: session.clone(),
                node_id: node.clone(),
                conversation_id: plan.conversation_id.clone(),
            };
            let clock = self.schedule_clock.clone();
            #[cfg(test)]
            let runtime_handle = tokio::runtime::Handle::current();
            #[cfg(test)]
            // Only explicitly registered read hooks belong in this path. Creating
            // the full per-target fixture here distorts native scale measurements.
            let probe = self
                .registry
                .0
                .lock()
                .expect("registry mutex")
                .probes
                .get(&binding.conversation_id)
                .cloned();
            let work = move || {
                let _permit = permit;
                #[cfg(test)]
                if let Some(probe) = &probe {
                    runtime_handle.block_on(probe.schedule_native_read.park());
                }
                let store = plan.open().map_err(error)?;
                let result = operation
                    .execute(&store, &binding, clock.as_ref())
                    .map_err(error);
                #[cfg(test)]
                if let Some(probe) = probe
                    && probe
                        .pause_schedule_read_return
                        .swap(false, Ordering::SeqCst)
                {
                    runtime_handle.block_on(probe.schedule_read_return.park());
                }
                result
            };
            if scan_lane {
                self.schedule_scan_read_lane
                    .submit(work)
                    .await
                    .map_err(error)?
            } else {
                tokio::task::spawn_blocking(work).await.map_err(error)?
            }
        };
        tokio::select! {biased;
            ()=self.schedule_stop.cancelled()=>Err(error("Scheduler admission is closed")),
            ()=self.clock.wait_until_millis(deadline)=>{
                self.schedule_diagnostics.lock().expect("Scheduler diagnostics").read_timeouts+=1;
                Err(error("Scheduler read budget exceeded"))
            },
            result=work=>result,
        }
    }
    fn note_schedule_change(&self, result: &ScheduleOperationResult) {
        if matches!(
            result,
            ScheduleOperationResult::Admission(
                ScheduleAdmission::Admitted { .. } | ScheduleAdmission::WorkflowAdmitted { .. }
            ) | ScheduleOperationResult::WorkflowRecovery(_)
        ) {
            self.schedule_changed.notify_one();
        }
    }
    pub(crate) fn close_schedule_admission(&self) {
        self.registry
            .0
            .lock()
            .expect("registry mutex")
            .schedule_open = false;
        self.schedule_stop.cancel();
        self.schedule_changed.notify_one();
    }
    fn schedule_commit_permit(
        &self,
        binding: &ScheduleBinding,
        recovering: bool,
    ) -> Result<CommitPermit, RuntimeManagerError> {
        let state = self.registry.0.lock().expect("registry mutex");
        if !state.schedule_open
            || state.retiring_sessions.contains(&binding.session_id)
            || !state.entries.contains_key(&binding.conversation_id)
        {
            return Err(error("Scheduler admission is closed"));
        }
        if !recovering
            && state
                .schedule_write_fenced
                .contains(&binding.conversation_id)
        {
            return Err(error("Scheduler store requires explicit native recovery"));
        }
        state.schedule_commits.send_modify(|n| *n += 1);
        Ok(CommitPermit(state.schedule_commits.clone()))
    }
    #[allow(clippy::too_many_lines)] // Selection, registered ownership and owned reply stay in one protocol.
    pub(crate) async fn schedule_operation(
        &self,
        session: &SessionId,
        node: &SessionNodeId,
        operation: ScheduleOperation,
    ) -> Result<ScheduleOperationResult, RuntimeManagerError> {
        if matches!(
            &operation,
            ScheduleOperation::WorkflowRecovery { .. } | ScheduleOperation::Inspect { .. }
        ) {
            let scan = matches!(operation, ScheduleOperation::Inspect { .. });
            return self.schedule_read(session, node, operation, scan).await;
        }
        loop {
            let target = self
                .sessions
                .resolve_session_target(session, Some(node))
                .await
                .map_err(error)?;
            let binding = ScheduleBinding {
                session_id: session.clone(),
                node_id: target.id,
                conversation_id: target.conversation_id,
            };
            let controller = self
                .sessions
                .catalog
                .lock()
                .await
                .controller()
                .map_err(error)?;
            let selected = {
                let mut state = self.registry.0.lock().expect("registry mutex");
                if !state.schedule_open || state.retiring_sessions.contains(session) {
                    return Err(error("Scheduler admission is closed"));
                }
                if !matches!(&operation, ScheduleOperation::Recover)
                    && state
                        .schedule_write_fenced
                        .contains(&binding.conversation_id)
                {
                    return Err(error("Scheduler store requires explicit native recovery"));
                }
                if matches!(&operation, ScheduleOperation::Recover)
                    && matches!(
                        state.entries.get(&binding.conversation_id),
                        Some(Entry::Loaded(_))
                    )
                {
                    return Err(error("unload the runtime before cold storage recovery"));
                }
                match state.entries.get(&binding.conversation_id) {
                    Some(Entry::Loaded(resident)) => Selection::Hot(resident.identity.clone()),
                    Some(Entry::Loading(flight) | Entry::Unloading { flight, .. }) => {
                        Selection::Wait(flight.clone())
                    }
                    Some(Entry::StorageOnly(flight)) => Selection::Wait(flight.retirement.clone()),
                    None => {
                        if state
                            .entries
                            .values()
                            .filter(|entry| matches!(entry, Entry::StorageOnly(_)))
                            .count()
                            >= 64
                        {
                            state.refuse("schedule_storage_capacity");
                            return Err(error("Scheduler storage flight capacity exhausted"));
                        }
                        let flight = StorageFlight::new(binding.clone());
                        state.entries.insert(
                            binding.conversation_id.clone(),
                            Entry::StorageOnly(flight.clone()),
                        );
                        self.spawn_schedule_storage(
                            flight.clone(),
                            controller.clone(),
                            operation.clone(),
                        );
                        Selection::Cold(flight)
                    }
                }
            };
            match selected {
                Selection::Wait(flight) => {
                    #[cfg(test)]
                    self.probe(&binding.conversation_id)
                        .storage_joined
                        .send_modify(|n| *n += 1);
                    flight.wait().await.operation_result()?;
                }
                Selection::Cold(flight) => return flight.result().await,
                Selection::Hot(identity) => {
                    let lease = match identity.client().admit_operation() {
                        Ok(lease) => lease,
                        Err(RuntimeManagerError::StaleIncarnation) => continue,
                        Err(e) => return Err(e),
                    };
                    let owner = self.clone();
                    let operation = operation.clone();
                    let (sender, receiver) = tokio::sync::oneshot::channel();
                    tokio::spawn(async move {
                        #[cfg(test)]
                        owner
                            .probe(&binding.conversation_id)
                            .before_operation
                            .park()
                            .await;
                        let task = tokio::task::spawn_blocking(move || {
                            let lease = lease;
                            let ownership = controller.ownership_mutation().map_err(error)?;
                            let permit = owner.schedule_commit_permit(&binding, false)?;
                            #[cfg(test)]
                            let busy = owner
                                .probe(&binding.conversation_id)
                                .schedule_writer_busy
                                .clone();
                            #[cfg(test)]
                            let _busy_probe =
                                crate::durable::sqlite::busy_probe::observe(move |count| {
                                    if count == 0 {
                                        busy.send_replace(true);
                                    }
                                });
                            let result = lease.schedule_operation(&binding, &operation);
                            drop(permit);
                            drop(ownership);
                            drop(lease);
                            if matches!(&result, Err(RuntimeManagerError::ScheduleStore(_))) {
                                owner
                                    .registry
                                    .0
                                    .lock()
                                    .expect("registry mutex")
                                    .schedule_write_fenced
                                    .insert(binding.conversation_id.clone());
                            }
                            if let Ok(result) = &result {
                                owner.note_schedule_change(result);
                            }
                            result
                        })
                        .await
                        .map_err(error)
                        .and_then(|result| result);
                        let _ = sender.send(task);
                    });
                    return receiver.await.map_err(error)?;
                }
            }
        }
    }
    #[allow(clippy::too_many_lines)] // Explicit acquire/commit/close/terminal ownership phases.
    fn spawn_schedule_storage(
        &self,
        flight: Arc<StorageFlight>,
        controller: Arc<crate::runtime::local_storage::ProductController>,
        operation: ScheduleOperation,
    ) {
        let owner = self.clone();
        let terminal = StorageTerminal {
            owner: self.clone(),
            flight: flight.clone(),
            finished: false,
            recovering: matches!(&operation, ScheduleOperation::Recover),
        };
        tokio::spawn(async move {
            #[cfg(test)]
            owner
                .probe(&flight.binding.conversation_id)
                .storage_registered
                .park()
                .await;
            let access = owner
                .sessions
                .acquire_session(&flight.binding.session_id, Some(&flight.binding.node_id))
                .await
                .map_err(error);
            let result = match access {
                Err(e) => Err(e),
                Ok(access) => {
                    flight.resources.lock().expect("storage resources").access = Some(access);
                    #[cfg(test)]
                    owner
                        .probe(&flight.binding.conversation_id)
                        .storage_before_open
                        .park()
                        .await;
                    let worker = owner.clone();
                    let current = flight.clone();
                    let opened = tokio::task::spawn_blocking(move || {
                        let mut resources = current.resources.lock().expect("storage resources");
                        let access = resources.access.as_ref().expect("storage allocation");
                        let lease = crate::runtime::local_storage::ConversationAccess::existing_for_controller(
                            controller.clone(),
                            &access.allocation_path,
                        )
                        .map_err(|e| {
                            RuntimeManagerError::ScheduleStore(
                                crate::durable::ConversationStoreError::Storage(e.to_string()),
                            )
                        })?;
                        resources.store = Some(
                            SqliteConversationStore::recover_existing(
                                current.binding.conversation_id.clone(),
                                &access.database_path,
                                std::sync::Arc::new(lease),
                            )
                            .map_err(RuntimeManagerError::ScheduleStore)?,
                        );
                        Ok::<_, RuntimeManagerError>(())
                    })
                    .await
                    .map_err(error)
                    .and_then(|result| result);
                    if let Err(e) = opened {
                        Err(e)
                    } else {
                        #[cfg(test)]
                        owner
                            .probe(&flight.binding.conversation_id)
                            .storage_before_commit
                            .park()
                            .await;
                        let current = flight.clone();
                        tokio::task::spawn_blocking(move || {
                            let resources = current.resources.lock().expect("storage resources");
                            let _ownership = resources
                                .access
                                .as_ref()
                                .expect("storage allocation")
                                .allocation
                                .ownership_mutation()
                                .map_err(error)?;
                            let _permit = worker.schedule_commit_permit(
                                &current.binding,
                                matches!(&operation, ScheduleOperation::Recover),
                            )?;
                            #[cfg(test)]
                            assert!(
                                !worker
                                    .probe(&current.binding.conversation_id)
                                    .panic_storage_once
                                    .swap(false, Ordering::SeqCst),
                                "injected storage operation panic"
                            );
                            #[cfg(test)]
                            if worker
                                .probe(&current.binding.conversation_id)
                                .fail_storage_accept_once
                                .swap(false, Ordering::SeqCst)
                            {
                                resources
                                    .store
                                    .as_ref()
                                    .expect("storage writer")
                                    .fail_accept_remaining
                                    .store(1, Ordering::SeqCst);
                            }
                            operation
                                .execute(
                                    resources.store.as_ref().expect("storage writer"),
                                    &current.binding,
                                    worker.schedule_clock.as_ref(),
                                )
                                .map_err(RuntimeManagerError::ScheduleStore)
                        })
                        .await
                        .map_err(error)
                        .and_then(|result| result)
                    }
                }
            };
            #[cfg(test)]
            {
                owner
                    .probe(&flight.binding.conversation_id)
                    .storage_after_commit
                    .park()
                    .await;
                owner
                    .probe(&flight.binding.conversation_id)
                    .storage_before_close
                    .park()
                    .await;
            }
            let close_flight = flight.clone();
            #[cfg(test)]
            let fail_close = owner
                .probe(&flight.binding.conversation_id)
                .fail_storage_close_once
                .swap(false, Ordering::SeqCst);
            #[cfg(not(test))]
            let fail_close = false;
            let closed = tokio::task::spawn_blocking(move || {
                if fail_close {
                    return Err(error("injected storage close failure"));
                }
                let mut resources = close_flight
                    .resources
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(store) = resources.store.as_mut() {
                    store.close_storage_writer().map_err(error)?;
                }
                resources.store.take();
                resources.access.take();
                Ok::<_, RuntimeManagerError>(())
            })
            .await
            .map_err(error)
            .and_then(|result| result);
            #[cfg(test)]
            owner
                .probe(&flight.binding.conversation_id)
                .storage_after_release
                .park()
                .await;
            terminal.finish(result, closed);
        });
    }
}
/// Drop cannot claim absence while an allocation or connection remains retained.
struct StorageTerminal {
    recovering: bool,
    owner: SessionRuntimeManager,
    flight: Arc<StorageFlight>,
    finished: bool,
}
impl StorageTerminal {
    fn finish(
        mut self,
        mut result: Result<ScheduleOperationResult, RuntimeManagerError>,
        closed: Result<(), RuntimeManagerError>,
    ) {
        let mut state = self.owner.registry.0.lock().expect("registry mutex");
        if matches!(&result, Err(RuntimeManagerError::ScheduleStore(_))) {
            state
                .schedule_write_fenced
                .insert(self.flight.binding.conversation_id.clone());
        } else if self.recovering && result.is_ok() && closed.is_ok() {
            state
                .schedule_write_fenced
                .remove(&self.flight.binding.conversation_id);
        }
        if self.recovering
            && let Err(e) = &closed
        {
            result = Err(e.clone());
        }
        let retirement = match closed {
            Ok(()) => {
                state.remove(&self.flight.binding.conversation_id);
                Outcome::WriterAbsent(Ok(()))
            }
            Err(e) => {
                state.unload_failures += 1;
                Outcome::RetirementUnproven(e)
            }
        };
        drop(state);
        if let Ok(result) = &result {
            self.owner.note_schedule_change(result);
        }
        self.flight.result.send_replace(Some(result));
        self.flight.retirement.result.send_replace(Some(retirement));
        self.finished = true;
    }
}
impl Drop for StorageTerminal {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let resources = self
            .flight
            .resources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let absent = resources.store.is_none() && resources.access.is_none();
        drop(resources);
        let mut state = self.owner.registry.0.lock().expect("registry mutex");
        let e = error("Scheduler storage task terminated before writer retirement");
        let retirement = if absent {
            state.remove(&self.flight.binding.conversation_id);
            Outcome::WriterAbsent(Ok(()))
        } else {
            Outcome::RetirementUnproven(e.clone())
        };
        self.flight.result.send_replace(Some(Err(e)));
        self.flight.retirement.result.send_replace(Some(retirement));
    }
}

#[cfg(test)]
mod scan_read_lane_tests {
    use super::{RuntimeManagerError, ScanReadWorker, ScheduleScanReadLane};
    use std::sync::Arc;

    fn unavailable_worker() -> ScanReadWorker {
        ScanReadWorker {
            sender: None,
            active: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    #[tokio::test]
    async fn unavailable_scan_workers_fall_back_to_blocking_pool() {
        let lane = ScheduleScanReadLane {
            primary: Arc::new(unavailable_worker()),
            backup: Arc::new(unavailable_worker()),
        };
        let receiver = lane.submit(|| Ok::<_, RuntimeManagerError>(7));
        assert_eq!(receiver.await.unwrap().unwrap(), 7);
    }

    #[tokio::test]
    async fn dead_primary_scan_worker_falls_back_to_backup_and_is_not_reclaimed() {
        let (dead_sender, dead_receiver) = std::sync::mpsc::channel();
        drop(dead_receiver);
        let lane = ScheduleScanReadLane {
            primary: Arc::new(ScanReadWorker {
                sender: Some(dead_sender),
                active: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            }),
            backup: Arc::new(ScanReadWorker::spawn(1)),
        };
        let first = lane.submit(|| {
            Ok::<_, RuntimeManagerError>(std::thread::current().name().unwrap_or("").to_owned())
        });
        let first_name = first.await.unwrap().unwrap();
        assert_eq!(first_name, "rustx-scan-read-1");
        assert!(
            lane.primary
                .active
                .load(std::sync::atomic::Ordering::SeqCst)
        );
        let second = lane.submit(|| {
            Ok::<_, RuntimeManagerError>(std::thread::current().name().unwrap_or("").to_owned())
        });
        let second_name = second.await.unwrap().unwrap();
        assert_eq!(second_name, "rustx-scan-read-1");
    }

    #[tokio::test]
    async fn two_stalled_scan_workers_do_not_starve_a_later_read() {
        let lane = ScheduleScanReadLane::new();
        let (release_primary, wait_primary) = std::sync::mpsc::channel();
        let (release_backup, wait_backup) = std::sync::mpsc::channel();
        let primary = lane.submit(move || {
            wait_primary.recv().unwrap();
            Ok::<_, RuntimeManagerError>(())
        });
        let backup = lane.submit(move || {
            wait_backup.recv().unwrap();
            Ok::<_, RuntimeManagerError>(())
        });
        let (thread_name, thread_name_rx) = tokio::sync::oneshot::channel();
        let overflow = lane.submit(move || {
            let _ = thread_name.send(std::thread::current().name().unwrap_or("").to_owned());
            Ok::<_, RuntimeManagerError>(())
        });
        let name = tokio::time::timeout(std::time::Duration::from_secs(5), thread_name_rx)
            .await
            .unwrap()
            .unwrap();
        assert!(!name.starts_with("rustx-scan-read"));
        release_primary.send(()).unwrap();
        release_backup.send(()).unwrap();
        primary.await.unwrap().unwrap();
        backup.await.unwrap().unwrap();
        overflow.await.unwrap().unwrap();
    }
}

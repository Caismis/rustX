//! Residency transitions: load, compose, unload, retire and replace. Every
//! transition task owns a terminal guard; callers only watch its flight, and
//! no await or external work runs under the registry mutex.

use super::super::composition::LocalConversationCore;
use super::super::configuration::AdmittedSessionConfig;
use super::super::session::DisplayPreviewSubject;
use super::super::session::SessionId;
use super::super::session::SessionNodeId;
use super::super::session_controller::DisplayPreviewRepair;
use super::super::session_controller::SessionAccess;
use super::CompositionOutcome;
use super::Entry;
use super::Flight;
use super::LocalExecutionEndpoint;
use super::ManagedRuntime;
use super::NEXT_INCARNATION;
use super::Outcome;
use super::RegistryState;
use super::ResidentRuntime;
use super::RuntimeIncarnationId;
use super::RuntimeManagerError;
use super::RuntimeRegistry;
use super::SessionRuntimeManager;
use super::WriterCertainty;
use super::error;
use super::execution::local_sessions::PendingClient;
use crate::runtime::identity::ConversationId;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::sync::atomic::{AtomicBool, AtomicU64};
use tokio::sync::watch;

/// One registered residency flight owns a cold Session's provisional Client.
#[derive(Debug, Default)]
pub(super) struct LocalRuntimeAdmission {
    pub(super) starting: AtomicBool,
    pub(super) pending: Mutex<Option<Box<PendingLocalRuntime>>>,
}

#[derive(Debug)]
pub(super) struct PendingLocalRuntime {
    pub(super) client: PendingClient,
    pub(super) configuration: Option<AdmittedSessionConfig>,
}

async fn scheduled_target_pending(
    access: &SessionAccess,
    trigger: crate::scheduler::ScheduleTriggerId,
) -> Result<bool, RuntimeManagerError> {
    let id = access.node.conversation_id.clone();
    let path = access.database_path.clone();
    let allocation = access.allocation.clone();
    tokio::task::spawn_blocking(move || {
        let store = crate::durable::SqliteConversationStore::open_existing(id, &path)
            .map_err(error)?
            .with_lifecycle(allocation);
        Ok(store
            .schedule_summary()
            .map_err(error)?
            .ready
            .contains(&trigger))
    })
    .await
    .map_err(error)?
}

impl SessionRuntimeManager {
    /// Register the accepted exact-node receipt before any async catalog lookup.
    /// Existing and future loading owners observe it under the same registry cut.
    pub(crate) fn accept_submission_intent(
        &self,
        session: &SessionId,
        node: &SessionNodeId,
        intent: super::super::composition::SubmissionIntent,
    ) -> Result<super::SubmissionReceipt, RuntimeManagerError> {
        let accepted = Arc::new(super::AcceptedSubmission {
            session: session.clone(),
            node: node.clone(),
            intent,
            initialization: Mutex::new(None),
        });
        let mut registry = self.registry.0.lock().expect("registry mutex");
        if registry.draining {
            return Err(RuntimeManagerError::Draining);
        }
        if registry.retiring_sessions.contains(session) {
            return Err(error("Session retirement has fenced runtime admission"));
        }
        if let Some(id) = registry.by_session.get(session)
            && let Some(Entry::Loading(flight) | Entry::Unloading { flight, .. }) =
                registry.entries.get(id)
            && flight
                .target
                .get()
                .is_some_and(|target| target.0 == *session && target.1 == *node)
        {
            accepted.bind(&flight.initialization);
            flight.startup.record(intent).map_err(error)?;
        } else if let Some(id) = registry.by_session.get(session)
            && let Some(Entry::Loaded(runtime)) = registry.entries.get(id)
            && runtime.node == *node
        {
            accepted.bind(&runtime.initialization);
        }
        registry
            .submission_receipts
            .retain(|receipt| receipt.strong_count() > 0);
        registry.submission_receipts.push(Arc::downgrade(&accepted));
        Ok(super::SubmissionReceipt {
            accepted,
            registry: Arc::downgrade(&self.registry),
        })
    }

    /// Explicit user recovery replaces only a known failed initialization.
    /// Automatic attach/reconnect never invokes this boundary or replays input.
    pub(crate) async fn retry_failed_initialization(
        &self,
        session: &SessionId,
        node: Option<&SessionNodeId>,
        intent: super::super::composition::SubmissionIntent,
    ) -> Result<(), RuntimeManagerError> {
        // The catalog selects the retry target. A retained failure for an older
        // node must never redirect recovery after a cold branch is published.
        let target = self
            .sessions
            .resolve_session_target(session, node)
            .await
            .map_err(error)?;
        let id = target.conversation_id;
        let node = target.id;
        let mut registry = self.registry.0.lock().expect("registry mutex");
        registry.check_session(session, &id)?;
        if !registry.failed_submissions.contains_key(&id) {
            return Ok(());
        }
        registry.reserve()?;
        let flight = Flight::new();
        flight.startup.record(intent).map_err(error)?;
        registry.initialize_loading(&flight, session, &node)?;
        registry.failed_submissions.remove(&id);
        registry.by_session.insert(session.clone(), id.clone());
        registry
            .entries
            .insert(id.clone(), Entry::Loading(flight.clone()));
        self.spawn_load(id, session.clone(), node, flight);
        Ok(())
    }

    /// Start or join the ordinary bounded load owner without awaiting MCP.
    /// The caller captures the native receipt before its first await.
    pub(crate) async fn record_submission_intent(
        &self,
        receipt: super::SubmissionReceipt,
    ) -> Result<(), RuntimeManagerError> {
        if receipt.accepted.is_cancelled() {
            return Err(RuntimeManagerError::LoadingCancelled);
        }
        let session = &receipt.accepted.session;
        let node = &receipt.accepted.node;
        let intent = receipt.accepted.intent;
        let target = self
            .sessions
            .resolve_session_target(session, Some(node))
            .await
            .map_err(error)?;
        #[cfg(test)]
        self.probe(&target.conversation_id)
            .before_submission_registration
            .park()
            .await;
        let start = loop {
            let (start, storage) = {
                let mut registry = self.registry.0.lock().expect("registry mutex");
                if receipt.accepted.is_cancelled() {
                    return Err(RuntimeManagerError::LoadingCancelled);
                }
                registry.check_session(session, &target.conversation_id)?;
                match registry.entries.get(&target.conversation_id) {
                    Some(Entry::Loading(flight)) => {
                        if !receipt.accepted.bind(&flight.initialization) {
                            return Err(RuntimeManagerError::LoadingCancelled);
                        }
                        flight.startup.record(intent).map_err(error)?;
                        (None, None)
                    }
                    Some(Entry::Loaded(runtime)) => {
                        return if receipt.accepted.bind(&runtime.initialization) {
                            Ok(())
                        } else {
                            Err(RuntimeManagerError::LoadingCancelled)
                        };
                    }
                    Some(Entry::Unloading { flight, .. }) => {
                        if flight.prepares_runtime.load(Ordering::Acquire)
                            && !receipt.accepted.bind(&flight.initialization)
                        {
                            return Err(RuntimeManagerError::LoadingCancelled);
                        }
                        flight.startup.record(intent).map_err(error)?;
                        flight
                            .submission_restart
                            .lock()
                            .expect("submission restart")
                            .get_or_insert((session.clone(), target.id.clone()));
                        (None, None)
                    }
                    Some(Entry::StorageOnly(storage)) => {
                        #[cfg(test)]
                        if let Some(probe) = registry.probes.get(&target.conversation_id) {
                            probe.joined.send_modify(|n| *n += 1);
                        }
                        (None, Some(storage.retirement.clone()))
                    }
                    None => {
                        registry.reserve()?;
                        let flight = Flight::new();
                        flight.startup.note_recovery_receipt(intent);
                        if !receipt.accepted.bind(&flight.initialization) {
                            return Err(RuntimeManagerError::LoadingCancelled);
                        }
                        flight.startup.record(intent).map_err(error)?;
                        registry.initialize_loading(&flight, session, &target.id)?;
                        registry.failed_submissions.remove(&target.conversation_id);
                        registry
                            .by_session
                            .insert(session.clone(), target.conversation_id.clone());
                        registry.entries.insert(
                            target.conversation_id.clone(),
                            Entry::Loading(flight.clone()),
                        );
                        (Some(flight), None)
                    }
                }
            };
            if let Some(storage) = storage {
                storage.wait().await.operation_result()?;
            } else {
                break start;
            }
        };
        if let Some(flight) = start {
            self.spawn_load(target.conversation_id, session.clone(), target.id, flight);
        }
        Ok(())
    }

    /// Warm loads reuse the current incarnation. Loads racing unload wait for
    /// its terminal result, then cold load; failed unload remains a closed slot.
    /// # Errors
    /// Acquisition, resolution, admission, composition and shutdown errors.
    /// # Panics
    /// Panics if an internal residency mutex was poisoned.
    pub async fn load(
        &self,
        session: &SessionId,
        node: Option<&SessionNodeId>,
    ) -> Result<Arc<ManagedRuntime>, RuntimeManagerError> {
        self.load_with_startup(session, node, None).await
    }

    async fn load_with_startup(
        &self,
        session: &SessionId,
        node: Option<&SessionNodeId>,
        mut startup: Option<super::super::composition::McpInitialSubmission>,
    ) -> Result<Arc<ManagedRuntime>, RuntimeManagerError> {
        let recovery_received = super::super::composition::SubmissionIntent::now();
        loop {
            // Identity resolution takes no ConversationAccess. Only a registered
            // flight may acquire allocation authority and compose a runtime.
            let target = self
                .sessions
                .resolve_session_target(session, node)
                .await
                .map_err(error)?;
            let id = target.conversation_id.clone();
            #[cfg(test)]
            let id_for_probe = id.clone();
            #[cfg(test)]
            self.probe(&id).before_load_registration.park().await;
            let (flight, conflict) = {
                let mut registry = self.registry.0.lock().expect("registry mutex");
                if let Err(conflict) = registry.check_session(session, &id) {
                    let RuntimeManagerError::SessionAlreadyResident {
                        resident_conversation,
                        ..
                    } = &conflict
                    else {
                        return Err(conflict);
                    };
                    let flight = match registry.entries.get(resident_conversation) {
                        Some(Entry::Loading(flight))
                            if self.local_sessions_configured()
                                && matches!(
                                    self.execution.configuration_endpoint(session),
                                    Ok(None)
                                ) =>
                        {
                            flight
                        }
                        Some(Entry::Loading(flight) | Entry::Unloading { flight, .. })
                            if flight.local_admission.starting.load(Ordering::Acquire) =>
                        {
                            flight
                        }
                        _ => return Err(conflict),
                    };
                    // Share the Session's cold Client admission outcome. A
                    // successful admission still permits only one live writer.
                    (flight.clone(), Some(conflict))
                } else {
                    let flight = match registry.entries.get(&id) {
                        Some(Entry::Loaded(runtime)) => {
                            let (identity, resident) = (runtime.identity.clone(), runtime.clone());
                            drop(registry);
                            self.rebind_configuration_runtime(session, &resident);
                            return Ok(identity);
                        }
                        Some(Entry::StorageOnly(storage)) => storage.retirement.clone(),
                        Some(Entry::Loading(flight) | Entry::Unloading { flight, .. }) => {
                            flight.clone()
                        }
                        None if registry.failed_submissions.contains_key(&id) => {
                            registry.failed_submissions[&id].clone()
                        }
                        None => {
                            registry.reserve()?;
                            let flight = Flight::with_startup(startup.take().unwrap_or_default());
                            flight.startup.note_recovery_receipt(recovery_received);
                            registry.initialize_loading(&flight, session, &target.id)?;
                            // Session claim and Conversation flight publish atomically.
                            registry.by_session.insert(session.clone(), id.clone());
                            // Same-id load linearization: exactly one claimant can
                            // install this Loading flight before releasing the lock.
                            registry
                                .entries
                                .insert(id.clone(), Entry::Loading(flight.clone()));
                            self.spawn_load(id, session.clone(), target.id, flight.clone());
                            flight
                        }
                    };
                    (flight, None)
                }
            };
            #[cfg(test)]
            self.probe(&id_for_probe).joined.send_modify(|n| *n += 1);
            let inherited_startup = flight.startup.clone();
            let result = flight.wait().await.operation_result()?;
            if flight.initialization.is_retiring() {
                return Err(RuntimeManagerError::LoadingCancelled);
            }
            if let Some(conflict) = conflict {
                return Err(conflict);
            }
            if let Some(runtime) = result {
                self.registry
                    .0
                    .lock()
                    .expect("registry mutex")
                    .check_session(session, runtime.conversation_id())?;
                return Ok(runtime);
            }
            startup.get_or_insert(inherited_startup);
        }
    }

    pub(super) async fn activate_scheduled_target(
        &self,
        binding: &crate::scheduler::ScheduleBinding,
        trigger: &crate::scheduler::ScheduleTriggerId,
    ) -> Result<(), RuntimeManagerError> {
        if trigger.schedule_id.conversation_id != binding.conversation_id {
            return Err(error("scheduled target binding mismatch"));
        }
        loop {
            let flight = {
                let mut state = self.registry.0.lock().expect("registry mutex");
                if !state.schedule_open {
                    return Err(error("Scheduler admission is closed"));
                }
                state.check_session(&binding.session_id, &binding.conversation_id)?;
                #[cfg(test)]
                state
                    .schedule_activation_started
                    .send_replace(Some(binding.conversation_id.clone()));
                match state.entries.get(&binding.conversation_id) {
                    Some(Entry::Loaded(resident)) => {
                        let wake = resident.scheduled_wake.clone();
                        drop(state);
                        wake.notify_one();
                        return Ok(());
                    }
                    Some(Entry::Loading(flight) | Entry::Unloading { flight, .. }) => {
                        flight.clone()
                    }
                    Some(Entry::StorageOnly(storage)) => storage.retirement.clone(),
                    None => {
                        state.reserve()?;
                        let flight = Flight::new();
                        let received = super::super::composition::SubmissionIntent::now();
                        flight.startup.note_recovery_receipt(received);
                        state.initialize_loading(&flight, &binding.session_id, &binding.node_id)?;
                        flight.prepares_runtime.store(true, Ordering::Release);
                        state
                            .by_session
                            .insert(binding.session_id.clone(), binding.conversation_id.clone());
                        state.entries.insert(
                            binding.conversation_id.clone(),
                            Entry::Loading(flight.clone()),
                        );
                        let terminal = TerminalGuard::new(
                            self,
                            binding.conversation_id.clone(),
                            flight.clone(),
                            WriterCertainty::Absent,
                        );
                        let owner = self.clone();
                        let binding = binding.clone();
                        let trigger = trigger.clone();
                        let loading = flight.clone();
                        tokio::spawn(async move {
                            let result = async {
                                let access = owner
                                    .sessions
                                    .acquire_session(&binding.session_id, Some(&binding.node_id))
                                    .await
                                    .map_err(error)?;
                                if access.node.conversation_id != binding.conversation_id {
                                    return Err(error("scheduled destination changed"));
                                }
                                if !scheduled_target_pending(&access, trigger).await? {
                                    return Ok(None);
                                }
                                loading.startup.record(received).map_err(error)?;
                                owner.compose(access, &loading).await.map(Some)
                            }
                            .await;
                            terminal.finish(result);
                        });
                        flight
                    }
                }
            };
            // A successful cold admission whose target was already adopted is a no-op.
            match flight.wait().await {
                Outcome::Resident(_) | Outcome::WriterAbsent(Ok(())) => return Ok(()),
                other => {
                    other.operation_result()?;
                }
            }
        }
    }

    fn rebind_configuration_runtime(&self, session: &SessionId, resident: &ResidentRuntime) {
        if let Some(runtime) = resident.shutdown_runtime()
            && self
                .applications
                .rebind_runtime(session.as_ref(), &runtime, || {
                    self.is_current_resident(session, resident.identity.incarnation)
                })
        {
            self.applications.run(self.clone());
        }
    }

    pub(super) fn spawn_load(
        &self,
        id: ConversationId,
        session: SessionId,
        node: SessionNodeId,
        flight: Arc<Flight>,
    ) {
        flight.prepares_runtime.store(true, Ordering::Release);
        let owner = self.clone();
        let terminal =
            TerminalGuard::new(self, id.clone(), flight.clone(), WriterCertainty::Absent);
        // The flight is registered before this task can acquire allocation access.
        tokio::spawn(async move {
            let result = owner
                .acquire_and_compose(&id, &session, &node, &flight)
                .await
                .map(Some);
            terminal.finish(result);
        });
    }

    async fn acquire_and_compose(
        &self,
        id: &ConversationId,
        session: &SessionId,
        node: &SessionNodeId,
        flight: &Arc<Flight>,
    ) -> Result<Arc<ResidentRuntime>, RuntimeManagerError> {
        if self.registry.0.lock().expect("registry mutex").draining {
            return Err(RuntimeManagerError::Draining);
        }
        #[cfg(test)]
        {
            let probe = self.probe(id);
            probe.before_allocation.park().await;
            probe
                .acquisitions
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        if flight.initialization.is_retiring() {
            return Err(RuntimeManagerError::LoadingCancelled);
        }
        let access = self
            .sessions
            .acquire_session(session, Some(node))
            .await
            .map_err(error)?;
        if access.node.conversation_id != *id {
            return Err(error("Thread execution destination changed"));
        }
        self.compose(access, flight).await
    }

    fn configuration_endpoint_for_admission(
        &self,
        flight: &Flight,
        session: &SessionId,
    ) -> Result<Option<Arc<LocalExecutionEndpoint>>, RuntimeManagerError> {
        let endpoint =
            flight.with_admission(self, || self.execution.configuration_endpoint(session))?;
        if endpoint.is_none() {
            self.require_unclaimed_workspace(session)?;
        }
        Ok(endpoint)
    }

    fn initial_session_configuration(
        &self,
        access: &SessionAccess,
        flight: &Flight,
        provisional: Option<&Arc<LocalExecutionEndpoint>>,
    ) -> Result<AdmittedSessionConfig, RuntimeManagerError> {
        use super::super::configuration::application::ApplicationState;
        let session = &access.session.id;
        let bindings = &self.sessions.configuration_bindings;
        flight.with_admission(self, || Ok(()))?;
        if provisional.is_none()
            && let Some(paths) = bindings
                .lock()
                .expect("Session configuration bindings")
                .get(session)
                .cloned()
        {
            return Ok(paths);
        }
        for _ in 0..3 {
            let (input, expected_settings) = {
                let catalog = self.sessions.catalog.blocking_lock();
                (
                    catalog.lineage(session, None).map_err(error)?.1.input(),
                    catalog.settings_revision(session).map_err(error)?,
                )
            };
            let endpoint = if let Some(endpoint) = provisional {
                Some(endpoint.clone())
            } else {
                self.configuration_endpoint_for_admission(flight, session)?
            };
            if let Some(endpoint) = &endpoint {
                self.repair_bound_workspace(endpoint);
            } else {
                self.require_workspace_settled(&input.cwd)?;
                self.repair_session_sources(&input);
            }
            let mut application = self.applications.lock();
            let paths = if let Some(endpoint) = endpoint {
                let source_cut = application.source_cut(&input.cwd);
                drop(application);
                let capture = ApplicationState::initial_bound_session(
                    &self.configuration,
                    &input,
                    &self.credentials,
                    &endpoint,
                    true,
                );
                #[cfg(test)]
                self.configuration
                    .test_hooks
                    .reach("before_bound_initial_publication");
                application = self.applications.lock();
                if application.source_cut(&input.cwd) != source_cut {
                    continue;
                }
                flight.with_admission(self, || {
                    if !self
                        .execution
                        .configuration_endpoint(session)?
                        .is_some_and(|current| Arc::ptr_eq(&current, &endpoint))
                    {
                        return Err(error(
                            "Workspace configuration binding changed during capture",
                        ));
                    }
                    capture.map_err(error)
                })?
            } else {
                if self
                    .configuration_endpoint_for_admission(flight, session)?
                    .is_some()
                {
                    continue;
                }
                let capture = application.initial_binding(
                    &self.configuration,
                    &input,
                    &self.credentials,
                    true,
                );
                flight.with_admission(self, || capture.map_err(error))?
            };
            // Session authoring can commit while a Client is reading the
            // Workspace. Publication shares its fence with source ingestion.
            let catalog = self.sessions.catalog.blocking_lock();
            if catalog.settings_revision(session).map_err(error)? != expected_settings {
                continue;
            }
            let paths = if provisional.is_some() {
                paths
            } else {
                bindings
                    .lock()
                    .expect("Session configuration bindings")
                    .entry(session.clone())
                    .or_insert(paths)
                    .clone()
            };
            drop(application);
            return Ok(paths);
        }
        flight.with_admission(self, || {
            Err(error(
                "configuration sources changed during Session admission; retry the load",
            ))
        })
    }

    #[allow(clippy::too_many_lines)] // one ordered ownership transaction
    async fn compose(
        &self,
        access: SessionAccess,
        flight: &Arc<Flight>,
    ) -> Result<Arc<ResidentRuntime>, RuntimeManagerError> {
        // Every caller owns a registered Loading flight before acquiring this
        // fresh node. Archive cannot commit across that reservation; an earlier
        // identity-only read does not grant execution after archive commits.
        if access.node.archived {
            return Err(RuntimeManagerError::ThreadArchived);
        }
        #[cfg(test)]
        {
            let probe = self.probe(&access.node.conversation_id);
            probe
                .compositions
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            probe.before_compose.park().await;
            if probe
                .fail_compose_once
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                return Err(error("injected composition failure before writer creation"));
            }
            assert!(
                !probe
                    .panic_once
                    .swap(false, std::sync::atomic::Ordering::SeqCst),
                "injected composition task panic"
            );
        }
        if access.node.start_hooks {
            use crate::durable::hooks::HookStore;
            let store = crate::durable::SqliteConversationStore::open(
                access.node.conversation_id.clone(),
                &access.database_path,
            )
            .map_err(error)?;
            store
                .start_hook_budget("session-start", chrono::Utc::now())
                .map_err(error)?;
        }
        self.prepare_resumed_local_session(flight, &access.session.id, &access.settings.cwd)
            .await?;
        let provisional = flight
            .local_admission
            .pending
            .lock()
            .expect("local runtime admission")
            .as_ref()
            .map(|pending| pending.client.endpoint().clone());
        let owner = self.clone();
        let preparation = flight.clone();
        let (access, paths) = tokio::task::spawn_blocking(move || {
            let paths =
                owner.initial_session_configuration(&access, &preparation, provisional.as_ref())?;
            Ok::<_, RuntimeManagerError>((access, paths))
        })
        .await
        .map_err(error)??;
        if paths.runtime_root != access.allocation.root() {
            return Err(error(
                "configuration sources and Session controller belong to different user roots",
            ));
        }
        let startup = flight.startup.clone();
        let initialization = &flight.initialization;
        startup
            .bind_policy(paths.config.mcp_startup_policy)
            .map_err(error)?;
        #[cfg(test)]
        self.probe(&access.node.conversation_id)
            .before_recovery_inspection
            .park()
            .await;
        #[cfg(test)]
        if self
            .configuration
            .test_hooks
            .fault("after_initial_runtime_configuration")
        {
            return Err(error("injected composition failure after configuration"));
        }
        flight.with_admission(self, || Ok(()))?;
        let identity = paths.identity().to_owned();
        let registry = super::super::composition::load_model_registry(&paths, &self.dependencies)
            .map_err(error)?;
        flight.with_admission(self, || Ok(()))?;
        let lineage_request = if access.node.parent.is_some() {
            self.sessions
                .lineage_request(&access.session.id, &access.node.id)
                .await
        } else {
            None
        };
        let core = LocalConversationCore::compose_with_access(
            &paths,
            &self.dependencies,
            // Admission and settlement use the same UTC clock for retention.
            self.schedule_clock.clone(),
            registry,
            paths.config().clone(),
            super::super::session::SessionPersistentState::from_input(&paths.input),
            access.node.conversation_id.clone(),
            access.allocation_path,
            &access.database_path,
            access.allocation,
            startup,
            &initialization.cancellation,
            &access.node.dynamic_tools,
            Some(self.execution_scope(&access.session.id)),
            lineage_request,
        )
        .await
        .map_err(|failure| match failure {
            super::super::composition::LocalRuntimeError::Cancelled => {
                RuntimeManagerError::LoadingCancelled
            }
            failure => error(failure),
        })?;
        if access.node.start_hooks {
            Box::pin(core.run_start_gate(initialization.cancellation.clone()))
                .await
                .map_err(error)?;
        }
        core.runtime()
            .restore_configuration_binding(paths.binding_revision)
            .map_err(error)?;
        core.runtime()
            .tool_runtime()
            .schedule()
            .bind(
                crate::scheduler::ScheduleBinding {
                    session_id: access.session.id.clone(),
                    node_id: access.node.id.clone(),
                    conversation_id: access.node.conversation_id.clone(),
                },
                self.schedule_dirty.clone(),
                self.schedule_changed.clone(),
                self.schedule_catalog_changed.clone(),
            )
            .map_err(error)?;
        #[cfg(test)]
        if let Some(gate) = self
            .probe(&access.node.conversation_id)
            .activation
            .lock()
            .unwrap()
            .clone()
        {
            core.runtime().install_activation_gate(gate);
        }
        #[cfg(test)]
        if let Some(gate) = self
            .probe(&access.node.conversation_id)
            .initialization_admission
            .lock()
            .unwrap()
            .clone()
        {
            core.runtime().install_admission_gate(gate);
        }
        let composition = core.into_bound().map_err(error)?;
        if let Some(sink) = self.interaction_lifecycle.get() {
            composition
                .host()
                .install_interaction_lifecycle(sink.clone());
        }
        // The App Server display-projection seam (Issue #386). Two different
        // conditions live here and must not be confused:
        //
        // *Repair* is Session-owned metadata. It runs for **any** composed
        // node, because the subject it derives is the Session's root lineage,
        // not the node being composed: a Session reopened straight onto a
        // branch would otherwise keep a missing projection forever even though
        // its root already holds the authoritative first message. Repair is
        // idempotent and write-free when the projection is already correct, so
        // ordinary routing still writes nothing.
        //
        // *Arming the live publisher* is root-runtime-specific. Only the root
        // runtime can observe the Session's first ordinary user boundary, so
        // only a root composition whose root lineage has no boundary yet arms
        // the one-shot publisher on this still-inert runtime.
        //
        // Both are best-effort: canonical history is unaffected, and the row
        // falls back to identity until a later seam succeeds.
        let session_id = access.session.id.clone();
        if access.node.parent.is_none() {
            super::super::session_title::arm(
                self.sessions.downgrade_catalog(),
                &session_id,
                composition.runtime(),
            );
        }
        if let Err(error) = self.sessions.repair_activity(&session_id).await {
            tracing::warn!(%session_id, %error, "Session activity repair failed during composition");
        }
        super::super::session_activity::arm_activity(
            self.sessions.downgrade_catalog(),
            session_id.clone(),
            composition.runtime(),
        );
        match self
            .sessions
            .repair_display_preview_report(&session_id)
            .await
        {
            Ok(report) => {
                if access.node.parent.is_none()
                    && report.repair == DisplayPreviewRepair::EmptySubject
                    && report.subject == Some(DisplayPreviewSubject::NoBoundary)
                {
                    super::super::session_display_projection::arm_display_projection(
                        self.sessions.downgrade_catalog(),
                        session_id,
                        composition.runtime(),
                    );
                }
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    "Session display-preview repair failed during runtime composition"
                );
            }
        }
        let incarnation = RuntimeIncarnationId(
            NEXT_INCARNATION
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
                    next.checked_add(1)
                })
                .expect("process incarnation identity exhausted"),
        );
        if let Some(pending) = flight
            .local_admission
            .pending
            .lock()
            .expect("local runtime admission")
            .as_mut()
        {
            pending.configuration = Some(paths);
        }
        Ok(Arc::new_cyclic(|resident| ResidentRuntime {
            status_read: tokio::sync::Mutex::new(()),
            status_wake: Arc::new(tokio::sync::Notify::new()),
            node: access.node.id.clone(),
            initialization: initialization.clone(),
            operations: watch::channel(0).0,
            external: std::sync::atomic::AtomicUsize::new(0),
            activity: AtomicU64::new(0),
            idle: Mutex::new(None),
            identity: Arc::new(ManagedRuntime {
                conversation: access.node.conversation_id,
                incarnation,
                workspace_identity: identity,
                resident: resident.clone(),
                registry: Arc::downgrade(&self.registry),
            }),
            scheduled_wake: composition.runtime().scheduled_wake(),
            composition: Mutex::new(Some(composition)),
        }))
    }

    /// Unload commits only after native shutdown proves quiescence. Failure
    /// retains the old allocation/composition as Unloading; never a new writer.
    /// # Errors
    /// Shutdown failures are shared by all observers and do not commit unload.
    /// # Panics
    /// Panics if an internal residency mutex was poisoned.
    pub async fn unload(&self, id: &ConversationId) -> Result<(), RuntimeManagerError> {
        self.retire(id).await.operation_result().map(|_| ())
    }

    pub(super) async fn retire(&self, id: &ConversationId) -> Outcome {
        loop {
            let (flight, preparing) = {
                let mut registry = self.registry.0.lock().expect("registry mutex");
                match registry.entries.get(id) {
                    None => {
                        registry.remove(id);
                        return Outcome::WriterAbsent(Ok(()));
                    }
                    Some(Entry::StorageOnly(storage)) => (storage.retirement.clone(), false),
                    Some(Entry::Loading(flight)) => {
                        #[cfg(test)]
                        if let Some(probe) = registry.probes.get(id) {
                            probe.unloads_joined.send_modify(|n| *n += 1);
                        }
                        (flight.clone(), true)
                    }
                    Some(Entry::Unloading { flight, .. }) => {
                        #[cfg(test)]
                        if let Some(probe) = registry.probes.get(id) {
                            probe.unloads_joined.send_modify(|n| *n += 1);
                        }
                        (
                            flight.clone(),
                            flight.prepares_runtime.load(Ordering::Acquire),
                        )
                    }
                    Some(Entry::Loaded(runtime)) => {
                        let runtime = runtime.clone();
                        let flight = Flight::new();
                        // Residency claim; native begin_drain owns the actual
                        // inbound/shutdown winner, not this registry transition.
                        registry.entries.insert(
                            id.clone(),
                            Entry::Unloading {
                                _runtime: runtime.clone(),
                                flight: flight.clone(),
                            },
                        );
                        self.spawn_unload(id.clone(), runtime, flight.clone(), None);
                        (flight, false)
                    }
                }
            };
            // Cancellation joins the owning preparation through physical settlement.
            // The native activation CAS and this cancellation share the
            // initialization signal; neither holds the registry through recovery.
            if preparing {
                flight.cancel_loading();
            }
            // Joining replacement must also unload its resulting incarnation;
            // a replacement publication is not a successful unload result.
            match flight.wait().await {
                Outcome::Resident(_) => {}
                Outcome::WriterAbsent(Err(
                    RuntimeManagerError::LoadingCancelled | RuntimeManagerError::Draining,
                )) => {
                    return Outcome::WriterAbsent(Ok(()));
                }
                terminal => return terminal,
            }
        }
    }

    /// Claim unload only for the explicitly addressed live incarnation.
    /// # Errors
    /// Stale identities fail before any residency transition; shutdown failures
    /// retain the native fail-closed Unloading slot.
    /// # Panics
    /// Panics if the registry mutex is poisoned.
    pub async fn unload_incarnation(
        &self,
        id: &ConversationId,
        expected: RuntimeIncarnationId,
    ) -> Result<(), RuntimeManagerError> {
        let flight = {
            let mut registry = self.registry.0.lock().expect("registry mutex");
            let Some(Entry::Loaded(runtime)) = registry.entries.get(id) else {
                return Err(RuntimeManagerError::StaleIncarnation);
            };
            if runtime.identity.incarnation != expected {
                return Err(RuntimeManagerError::StaleIncarnation);
            }
            let runtime = runtime.clone();
            let flight = Flight::new();
            registry.entries.insert(
                id.clone(),
                Entry::Unloading {
                    _runtime: runtime.clone(),
                    flight: flight.clone(),
                },
            );
            self.spawn_unload(id.clone(), runtime, flight.clone(), None);
            flight
        };
        flight.wait().await.operation_result().map(|_| ())
    }

    /// Explicit targeted replacement. Old shutdown must succeed before cold
    /// resolution/composition; failure after that boundary leaves Unloaded.
    /// # Errors
    /// Acquisition, shutdown, configuration and composition failures are explicit.
    /// # Panics
    /// Panics if an internal residency mutex was poisoned.
    pub async fn replace(
        &self,
        session: &SessionId,
        node: Option<&SessionNodeId>,
    ) -> Result<Arc<ManagedRuntime>, RuntimeManagerError> {
        let recovery_received = super::super::composition::SubmissionIntent::now();
        loop {
            let target = self
                .sessions
                .resolve_session_target(session, node)
                .await
                .map_err(error)?;
            let id = target.conversation_id.clone();
            let (flight, claimed) = {
                let mut registry = self.registry.0.lock().expect("registry mutex");
                registry.check_session(session, &id)?;
                match registry.entries.get(&id) {
                    None => {
                        registry.reserve()?;
                        let flight = Flight::new();
                        flight.startup.note_recovery_receipt(recovery_received);
                        registry.initialize_loading(&flight, session, &target.id)?;
                        registry.failed_submissions.remove(&id);
                        registry.by_session.insert(session.clone(), id.clone());
                        registry
                            .entries
                            .insert(id.clone(), Entry::Loading(flight.clone()));
                        self.spawn_load(id, session.clone(), target.id, flight.clone());
                        (flight, true)
                    }
                    Some(Entry::StorageOnly(storage)) => (storage.retirement.clone(), false),
                    Some(Entry::Loading(flight) | Entry::Unloading { flight, .. }) => {
                        (flight.clone(), false)
                    }
                    Some(Entry::Loaded(runtime)) => {
                        let runtime = runtime.clone();
                        let flight = Flight::new();
                        flight.startup.note_recovery_receipt(recovery_received);
                        registry.initialize_loading(&flight, session, &target.id)?;
                        registry.entries.insert(
                            id.clone(),
                            Entry::Unloading {
                                _runtime: runtime.clone(),
                                flight: flight.clone(),
                            },
                        );
                        self.spawn_unload(
                            id,
                            runtime,
                            flight.clone(),
                            Some((session.clone(), target.id)),
                        );
                        (flight, true)
                    }
                }
            };
            let outcome = flight.wait().await.operation_result()?;
            if claimed {
                return outcome.ok_or_else(|| error("replacement did not publish a runtime"));
            }
        }
    }

    pub(super) fn spawn_unload(
        &self,
        id: ConversationId,
        runtime: Arc<ResidentRuntime>,
        flight: Arc<Flight>,
        replacement: Option<(SessionId, SessionNodeId)>,
    ) {
        self.spawn_unload_with_result(id, runtime, flight, replacement, None);
    }

    fn spawn_unload_with_result(
        &self,
        id: ConversationId,
        runtime: Arc<ResidentRuntime>,
        flight: Arc<Flight>,
        replacement: Option<(SessionId, SessionNodeId)>,
        admission_error: Option<RuntimeManagerError>,
    ) {
        runtime.initialization.request_retirement();
        if replacement.is_some() {
            flight.prepares_runtime.store(true, Ordering::Release);
        }
        let owner = self.clone();
        let mut terminal =
            TerminalGuard::new(self, id.clone(), flight.clone(), WriterCertainty::Unproven);
        tokio::spawn(async move {
            #[cfg(test)]
            owner.probe(&id).before_shutdown.park().await;
            #[cfg(test)]
            owner.probe(&id).draining_operations.send_replace(true);
            let host = runtime
                .composition
                .lock()
                .expect("composition mutex")
                .as_ref()
                .expect("resident composition")
                .host()
                .clone();
            // Presentation is downstream of admitted requests and native drain.
            // Wake read-only connection waits before waiting for those owners.
            host.inner.cancel_presentation_reads();
            // Loading cancellation already fences its owning initialization.
            // A published runtime first joins its admitted server operations.
            runtime.settle_operations().await;
            runtime.initialization.retire();
            let live = runtime.shutdown_runtime().expect("resident composition");
            let outcome = match if live.is_activated() {
                live.shutdown_outcome().await
            } else {
                live.rollback_preparation_outcome().await
            } {
                Ok(outcome) => outcome,
                Err(e) => {
                    terminal.finish(Err(error(format!("{e:?}"))));
                    return;
                }
            };
            if let Err(details) = outcome.physical {
                terminal.finish(Err(error(format!(
                    "native physical retirement unproven: {details:?}"
                ))));
                return;
            }
            runtime.initialization.clear_prepared();
            let shutdown = outcome.logical.map_err(|e| error(format!("{e:?}")));
            drop(live);
            if let Err(e) = host.inner.drain_projection().await {
                terminal.finish(Err(error(format!("projection drain failed: {e}"))));
                return;
            }
            drop(host);
            // Writer-transfer boundary: shutdown has permanently closed native
            // admission and proved settlement. Stale handles cannot reopen it.
            #[cfg(test)]
            if runtime.status_read.try_lock().is_err() {
                owner.probe(&id).draining_status.send_replace(true);
            }
            runtime.release_composition().await;
            terminal.writer = WriterCertainty::Absent;
            if let Err(error) = shutdown {
                owner
                    .registry
                    .0
                    .lock()
                    .expect("registry mutex")
                    .unload_failures += 1;
                terminal.finish(Err(error));
                return;
            }
            if let Some((session, node)) = replacement {
                let allowed = {
                    let mut registry = owner.registry.0.lock().expect("registry mutex");
                    if registry.draining {
                        false
                    } else {
                        registry
                            .entries
                            .insert(id.clone(), Entry::Loading(flight.clone()));
                        true
                    }
                };
                if !allowed {
                    terminal.finish(Err(RuntimeManagerError::Draining));
                    return;
                }
                #[cfg(test)]
                owner.probe(&id).after_writer_transfer.park().await;
                let result = owner
                    .acquire_and_compose(&id, &session, &node, &flight)
                    .await
                    .map(Some);
                terminal.finish(result);
            } else {
                terminal.finish(admission_error.map_or(Ok(None), Err));
            }
        });
    }
}

/// Owns terminal publication even if a transition panics or the executor drops
/// it. Failed Loading is removed; failed Unloading retains the old writer only
/// when native or projection physical retirement remains unproven.
/// There is no permanent abandoned Loading entry and no fabricated rollback.
struct TerminalGuard {
    owner: SessionRuntimeManager,
    registry: Arc<RuntimeRegistry>,
    id: ConversationId,
    flight: Arc<Flight>,
    finished: bool,
    candidate: Option<Arc<ResidentRuntime>>,
    writer: WriterCertainty,
}

impl TerminalGuard {
    fn new(
        owner: &SessionRuntimeManager,
        id: ConversationId,
        flight: Arc<Flight>,
        writer: WriterCertainty,
    ) -> Self {
        Self {
            owner: owner.clone(),
            registry: owner.registry.clone(),
            id,
            flight,
            finished: false,
            candidate: None,
            writer,
        }
    }
    #[allow(clippy::too_many_lines)] // One initialization publication, fenced against retirement.
    fn finish(mut self, result: CompositionOutcome) {
        let mut catalog_observer = None;
        let mut status_observer = None;
        if let Ok(Some(runtime)) = &result {
            // Install the incarnation in the flight owner while Loading still
            // excludes all other claimants. Activation can synchronously admit
            // recovered work (including SQLite), so never hold the map lock.
            // No await separates activation and Loaded/result publication.
            self.candidate = Some(runtime.clone());
            self.writer = WriterCertainty::Unproven;
            // Register every retained native owner while the composition is
            // inert, outside registry/control locks. It starts observing only
            // after Loaded is visible; a losing initialization drops it here.
            catalog_observer = self.owner.prepare_runtime_catalog_observer(runtime);
            status_observer = self.owner.prepare_status_observer(runtime);
            let can_activate = self
                .flight
                .initialization
                .install_prepared(runtime.shutdown_runtime().expect("prepared composition"));
            #[cfg(test)]
            self.owner
                .probe(&self.id)
                .before_prepared_admission
                .park_first_blocking();
            let admission_error = {
                let registry = self.registry.0.lock().expect("registry mutex");
                let control = self
                    .flight
                    .initialization
                    .control
                    .lock()
                    .expect("initialization control");
                self.check_runtime_admission(&registry, control.retirement_requested)
                    .err()
            };
            if admission_error.is_some() {
                self.flight.cancel_loading();
            }
            if can_activate && !self.flight.initialization.is_retiring() {
                runtime
                    .composition
                    .lock()
                    .expect("composition mutex")
                    .as_ref()
                    .expect("composition")
                    .activate();
            }
            if self.flight.initialization.is_retiring() {
                self.registry
                    .0
                    .lock()
                    .expect("registry mutex")
                    .entries
                    .insert(
                        self.id.clone(),
                        Entry::Unloading {
                            _runtime: runtime.clone(),
                            flight: self.flight.clone(),
                        },
                    );
                self.owner.spawn_unload_with_result(
                    self.id.clone(),
                    runtime.clone(),
                    self.flight.clone(),
                    None,
                    admission_error,
                );
                self.finished = true;
                return;
            }
        }
        if let Ok(Some(runtime)) = &result {
            #[cfg(test)]
            self.owner
                .probe(&self.id)
                .before_resident_publication
                .park_first_blocking();
            let pending = self
                .flight
                .local_admission
                .pending
                .lock()
                .expect("local runtime admission")
                .is_some();
            // Session creation already takes the configuration bindings lock
            // before residency publication. Use the same order for a cold load.
            let mut bindings = pending.then(|| {
                self.owner
                    .sessions
                    .configuration_bindings
                    .lock()
                    .expect("Session configuration bindings")
            });
            let mut registry = self.registry.0.lock().expect("registry mutex");
            let control = self
                .flight
                .initialization
                .control
                .lock()
                .expect("initialization control");
            if let Err(admission_error) =
                self.check_runtime_admission(&registry, control.retirement_requested)
            {
                drop(control);
                // Never publish a usable incarnation after deletion wins. The
                // original Loading flight now completes only after native drain.
                registry.entries.insert(
                    self.id.clone(),
                    Entry::Unloading {
                        _runtime: runtime.clone(),
                        flight: self.flight.clone(),
                    },
                );
                self.owner.spawn_unload_with_result(
                    self.id.clone(),
                    runtime.clone(),
                    self.flight.clone(),
                    None,
                    Some(admission_error),
                );
                self.finished = true;
                return;
            }
            if let Some(pending) = self.take_local_admission() {
                bindings
                    .as_mut()
                    .expect("local configuration publication")
                    .insert(
                        pending.client.session.clone(),
                        pending
                            .configuration
                            .expect("composed local Session configuration"),
                    );
                self.owner.keep_local_session(pending.client);
            }
            // Publication must share the fence check's lock.
            registry
                .entries
                .insert(self.id.clone(), Entry::Loaded(runtime.clone()));
            drop(control);
            #[cfg(test)]
            let attach = registry.resident_attach.clone();
            drop(registry);
            drop(bindings);
            if let Some(observer) = status_observer {
                tokio::spawn(observer);
            }
            if let Some(observer) = catalog_observer {
                tokio::spawn(observer);
            }
            self.report_resident(
                runtime,
                #[cfg(test)]
                &attach,
            );
            self.finished = true;
            return;
        }
        self.publish_after_local_cleanup(result.map(|_| ()));
        self.finished = true;
    }
    /// Every entry that publishes a resident (client load, Scheduler
    /// activation, recovery) attaches it to its configuration application
    /// before reporting it loaded, outside the registry lock: whoever learns
    /// of the resident reads its application.
    fn report_resident(
        &self,
        runtime: &Arc<ResidentRuntime>,
        #[cfg(test)] attach: &super::tests::AsyncGate,
    ) {
        if let (Some((session, _)), Some(conversation)) =
            (self.flight.target.get(), runtime.shutdown_runtime())
        {
            // Between taking this handle and the application lock, the
            // resident may be replaced; the rebind checks it is still current.
            #[cfg(test)]
            attach.park_first_blocking();
            if self
                .owner
                .applications
                .rebind_runtime(session.as_ref(), &conversation, || {
                    self.owner
                        .is_current_resident(session, runtime.identity.incarnation)
                })
            {
                self.owner.applications.run(self.owner.clone());
            }
        }
        self.flight
            .result
            .send_replace(Some(Outcome::Resident(runtime.identity.clone())));
    }

    fn take_local_admission(&self) -> Option<Box<PendingLocalRuntime>> {
        self.flight
            .local_admission
            .pending
            .lock()
            .expect("local runtime admission")
            .take()
    }

    fn check_runtime_admission(
        &self,
        registry: &RegistryState,
        retirement_requested: bool,
    ) -> Result<(), RuntimeManagerError> {
        self.flight
            .check_admission(registry, retirement_requested)?;
        if let Some(pending) = self
            .flight
            .local_admission
            .pending
            .lock()
            .expect("local runtime admission")
            .as_ref()
        {
            pending.client.admit().map_err(error)?;
        }
        Ok(())
    }

    fn publish_after_local_cleanup(&self, result: Result<(), RuntimeManagerError>) {
        let Some(pending) = self.take_local_admission() else {
            self.publish(result);
            return;
        };
        let terminal = Self::new(
            &self.owner,
            self.id.clone(),
            self.flight.clone(),
            self.writer,
        );
        self.owner
            .settle_failed_local_load(pending.client, move || {
                terminal.finish(result.map(|()| None));
            });
    }

    fn publish(&self, result: Result<(), RuntimeManagerError>) {
        if result.is_err() {
            self.flight.startup.release_preparation();
            self.flight.initialization.retire();
        }
        let mut registry = self.registry.0.lock().expect("registry mutex");
        let mut restart = None;
        let outcome = match self.writer {
            WriterCertainty::Absent => {
                let requested = self
                    .flight
                    .submission_restart
                    .lock()
                    .expect("submission restart")
                    .take();
                if let Some((session, node)) = requested.filter(|_| !registry.fenced(&self.id)) {
                    // Writer absence and the next ordinary load claim publish
                    // atomically. Every competing attach joins this exact clock.
                    let flight = Flight::with_startup(self.flight.startup.clone());
                    if let Err(error) = registry.initialize_loading(&flight, &session, &node) {
                        registry.remove(&self.id);
                        self.flight
                            .result
                            .send_replace(Some(Outcome::WriterAbsent(Err(error))));
                        return;
                    }
                    registry
                        .entries
                        .insert(self.id.clone(), Entry::Loading(flight.clone()));
                    registry.by_session.insert(session.clone(), self.id.clone());
                    restart = Some((session, node, flight));
                } else if result.is_err()
                    && self.flight.startup.has_submission()
                    && !registry.fenced(&self.id)
                    && !matches!(
                        result,
                        Err(RuntimeManagerError::LoadingCancelled
                            | RuntimeManagerError::Draining
                            | RuntimeManagerError::ThreadArchived)
                    )
                {
                    // Retain accepted preparation failures for explicit retry.
                    // Metadata-dependent archive refusals began no initialization.
                    registry.remove(&self.id);
                    registry
                        .failed_submissions
                        .insert(self.id.clone(), self.flight.clone());
                } else {
                    registry.remove(&self.id);
                }
                Outcome::WriterAbsent(result)
            }
            WriterCertainty::Unproven => {
                registry.unload_failures += 1;
                Outcome::RetirementUnproven(
                    result.expect_err("unproven writer cannot report retirement success"),
                )
            }
        };
        self.flight.result.send_replace(Some(outcome));
        self.owner.status.wake.notify_one();
        drop(registry);
        if let Some((session, node, flight)) = restart {
            self.owner
                .spawn_load(self.id.clone(), session, node, flight);
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if !self.finished {
            // Activation is synchronous/infallible in ordinary operation. If
            // an internal panic nevertheless interrupts it, retain the candidate
            // fail-closed: never remove a potentially activated writer's slot.
            if let Some(candidate) = self.candidate.take() {
                self.registry
                    .0
                    .lock()
                    .expect("registry mutex")
                    .entries
                    .insert(
                        self.id.clone(),
                        Entry::Unloading {
                            _runtime: candidate,
                            flight: self.flight.clone(),
                        },
                    );
            }
            self.publish_after_local_cleanup(Err(error(
                "runtime residency transition task terminated",
            )));
        }
    }
}

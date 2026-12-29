use super::super::session::SessionId;
use super::super::session_controller::SessionCreationId;
use super::Outcome;
use super::RuntimeManagerError;
use super::SessionRuntimeManager;
use super::error;

struct CreationReservation(Option<std::sync::Arc<super::RuntimeRegistry>>);
impl CreationReservation {
    fn reserve(
        registry: &std::sync::Arc<super::RuntimeRegistry>,
    ) -> Result<Self, super::super::session::SessionError> {
        let mut state = registry.0.lock().expect("registry mutex");
        if state.draining {
            return Err(super::super::session::SessionError::Catalog {
                detail: "server is draining".into(),
            });
        }
        state
            .reserve()
            .map_err(|error| super::super::session::SessionError::Catalog {
                detail: error.to_string(),
            })?;
        state.pending_creations += 1;
        Ok(Self(Some(registry.clone())))
    }
    fn publish(
        &mut self,
        result: &super::super::session_controller::SessionTransitionResult,
        flight: &std::sync::Arc<super::Flight>,
    ) -> bool {
        let owner = self.0.take().expect("reserved creation");
        let mut registry = owner.0.lock().expect("registry mutex");
        registry.pending_creations -= 1;
        if registry
            .check_session(&result.session.id, &result.session.active_conversation_id)
            .is_err()
        {
            return false;
        }
        registry
            .initialize_loading(flight, &result.session.id, &result.session.active_node)
            .expect("fresh created target is not retired");
        registry.by_session.insert(
            result.session.id.clone(),
            result.session.active_conversation_id.clone(),
        );
        assert!(
            registry
                .entries
                .insert(
                    result.session.active_conversation_id.clone(),
                    super::Entry::Loading(flight.clone())
                )
                .is_none(),
            "creation publishes one fresh residency owner"
        );
        true
    }
}
impl Drop for CreationReservation {
    fn drop(&mut self) {
        if let Some(registry) = self.0.take() {
            registry.0.lock().expect("registry mutex").pending_creations -= 1;
        }
    }
}

enum DeletionMode {
    RetireResidents,
    UnusedOnly,
}

struct SearchFenceGuard {
    index: std::sync::Arc<super::super::search::ConversationSearchIndex>,
    session: SessionId,
    keep_fenced: bool,
}

impl SearchFenceGuard {
    fn new(
        index: std::sync::Arc<super::super::search::ConversationSearchIndex>,
        session: SessionId,
    ) -> Self {
        index.fence_deleting_session(&session);
        Self {
            index,
            session,
            keep_fenced: false,
        }
    }

    fn keep_fenced(&mut self) {
        self.keep_fenced = true;
    }
}

impl Drop for SearchFenceGuard {
    fn drop(&mut self) {
        if !self.keep_fenced {
            self.index.unfence_session(&self.session);
        }
    }
}

impl SessionRuntimeManager {
    pub(crate) async fn archive_thread(
        &self,
        id: crate::runtime::identity::ConversationId,
        archived: bool,
    ) -> Result<super::super::session::threads::Thread, RuntimeManagerError> {
        let thread = self.sessions.thread(&id).await.map_err(error)?;
        let candidate = {
            let registry = self.registry.0.lock().expect("registry mutex");
            registry.check_session(&thread.session_id, &id)?;
            match registry.entries.get(&id) {
                Some(super::Entry::Loaded(resident)) if archived => Some(resident.clone()),
                None | Some(super::Entry::Loaded(_)) => None,
                _ => return Err(error("Thread initialization or retirement is in progress")),
            }
        };
        let candidate = if let Some(resident) = candidate {
            let native = resident
                .shutdown_runtime()
                .ok_or_else(|| error("Thread writer is retiring"))?;
            #[cfg(test)]
            self.probe(&id).archive_before_idle.enter();
            let epoch = native
                .idle_epoch()
                .map_err(|reason| error(format!("Thread is busy: {reason:?}")))?;
            #[cfg(test)]
            self.probe(&id).archive_before_claim.enter();
            Some((resident, native, epoch))
        } else {
            None
        };
        let retirement = {
            let catalog = self.sessions.catalog.lock().await;
            if archived {
                catalog.require_archivable(&thread).map_err(error)?;
            }
            let mut registry = self.registry.0.lock().expect("registry mutex");
            registry.check_session(&thread.session_id, &id)?;
            let resident = match (registry.entries.get(&id), candidate.as_ref()) {
                (Some(super::Entry::Loaded(current)), Some((resident, native, epoch)))
                    if std::sync::Arc::ptr_eq(current, resident) =>
                {
                    if *resident.operations.borrow() != 0 || !native.claim_idle(*epoch) {
                        return Err(error("Thread admission changed before archive"));
                    }
                    Some(resident.clone())
                }
                (None, None) => None,
                (Some(super::Entry::Loaded(_)), None) if !archived => None,
                _ => return Err(error("Thread residency changed before archive")),
            };
            if !registry.retiring_sessions.insert(thread.session_id.clone()) {
                return Err(error("Session retirement already owns admission"));
            }
            resident.map(|resident| {
                let flight = super::Flight::new();
                registry.entries.insert(
                    id.clone(),
                    super::Entry::Unloading {
                        _runtime: resident.clone(),
                        flight: flight.clone(),
                    },
                );
                (resident, flight)
            })
        };
        if let Some((resident, flight)) = retirement {
            self.spawn_unload(id.clone(), resident, flight.clone(), None);
            if let super::Outcome::RetirementUnproven(failure) = flight.wait().await {
                return Err(failure);
            }
        }
        let result = self
            .sessions
            .update_thread(
                &id,
                super::super::session::threads::ThreadUpdate::Archive(archived),
            )
            .await;
        if !result
            .as_ref()
            .is_err_and(super::super::session::SessionError::committed)
        {
            self.registry
                .0
                .lock()
                .expect("registry mutex")
                .retiring_sessions
                .remove(&thread.session_id);
        }
        result.map_err(error)
    }
    #[cfg(test)]
    pub(crate) async fn create_session(
        &self,
        settings: super::super::session::SessionPersistentState,
    ) -> Result<
        super::super::session_controller::SessionTransitionResult,
        super::super::session::SessionError,
    > {
        self.create_session_inner(settings, Vec::new(), None, None, None)
            .await
    }
    pub(crate) async fn create_thread(
        &self,
        settings: super::super::session::SessionPersistentState,
        dynamic_tools: Vec<crate::tools::host::HostToolDefinition>,
    ) -> Result<
        super::super::session_controller::SessionTransitionResult,
        super::super::session::SessionError,
    > {
        self.create_session_inner(settings, dynamic_tools, None, None, None)
            .await
    }
    pub(crate) async fn create_session_submitted(
        &self,
        settings: super::super::session::SessionPersistentState,
        dynamic_tools: Vec<crate::tools::host::HostToolDefinition>,
        receipt: super::super::composition::SubmissionIntent,
    ) -> Result<
        super::super::session_controller::SessionTransitionResult,
        super::super::session::SessionError,
    > {
        self.create_session_inner(settings, dynamic_tools, Some(receipt), None, None)
            .await
    }
    #[cfg(test)]
    async fn after_create_visibility(&self) {
        let hooks = self.configuration.test_hooks.clone();
        // A parked creator must not pin its newly spawned loading flight
        // in Tokio's worker-local LIFO slot.
        tokio::task::spawn_blocking(move || hooks.reach("create_after_visibility"))
            .await
            .expect("creation visibility test hook");
    }

    pub(super) async fn create_session_inner(
        &self,
        mut settings: super::super::session::SessionPersistentState,
        dynamic_tools: Vec<crate::tools::host::HostToolDefinition>,
        receipt: Option<super::super::composition::SubmissionIntent>,
        scheduled: Option<(&SessionId, Option<uuid::Uuid>)>,
        spawn: Option<super::fleet_spawn::Creation>,
    ) -> Result<
        super::super::session_controller::SessionTransitionResult,
        super::super::session::SessionError,
    > {
        use super::super::session::SessionError;
        crate::tools::host::validate_definitions(&dynamic_tools)
            .map_err(|detail| SessionError::Catalog { detail })?;
        let mut loading = receipt
            .map(|receipt| {
                let reservation = CreationReservation::reserve(&self.registry)?;
                let flight = super::Flight::new();
                flight
                    .startup
                    .record(receipt)
                    .map_err(|detail| SessionError::Catalog { detail })?;
                Ok::<_, SessionError>((reservation, flight))
            })
            .transpose()?;
        let input = settings.input();
        let (local, capture) = self.prepare_local_session(&input, scheduled).await?;
        let identity = if let Some(spawn) = spawn {
            if let Err(detail) =
                spawn.validate(&capture, local.endpoint().workspace_registration_id())
            {
                self.discard_local_session(local).await;
                return Err(SessionError::Catalog { detail });
            }
            SessionCreationId::Spawn(local.session.clone(), Box::new(spawn.origin), spawn.name)
        } else if scheduled.is_some() {
            SessionCreationId::Scheduled(local.session.clone())
        } else {
            SessionCreationId::Client(local.session.clone())
        };
        settings.model = capture.input.model.clone();
        let mut start = false;
        let creation = async {
            if let Some((_, flight)) = &loading {
                flight
                    .startup
                    .bind_policy(capture.config.mcp_startup_policy)
                    .map_err(|detail| SessionError::Catalog { detail })?;
            }
            self.sessions
                .create_session_for(
                    settings,
                    dynamic_tools,
                    Some(capture.clone()),
                    identity,
                    Some(local.hook_scope()),
                    || local.admit(),
                    |result| {
                        if let Some((reservation, flight)) = &mut loading {
                            start = reservation.publish(result, flight);
                        }
                    },
                )
                .await
        }
        .await;
        let result = match creation {
            Ok(created) => created,
            Err(error) => {
                self.discard_local_session(local).await;
                return Err(error);
            }
        };
        if start {
            #[cfg(test)]
            self.configuration.test_hooks.reach("create_before_load");
            self.spawn_load(
                result.session.active_conversation_id.clone(),
                result.session.id.clone(),
                result.session.active_node.clone(),
                loading.expect("submitted creation").1,
            );
        }
        #[cfg(test)]
        self.after_create_visibility().await;
        let mut application = self.applications.lock();
        application.register_session_scope(result.session.id.to_string(), &capture);
        self.applications.notify(&application);
        Ok(result)
    }

    fn release_session_retirement(&self, session: &SessionId) {
        self.registry
            .0
            .lock()
            .expect("registry mutex")
            .retiring_sessions
            .remove(session);
    }

    pub(crate) async fn delete_session(
        &self,
        session: &SessionId,
        revision: &str,
    ) -> Result<super::super::session::deletion::SessionDeleteResult, RuntimeManagerError> {
        self.delete_with_mode(session, revision, DeletionMode::RetireResidents)
            .await
    }

    pub(super) fn cleanup_busy(registry: &super::RegistryState, session: &SessionId) -> bool {
        registry.retiring_sessions.contains(session)
            || !registry.session_entries(session).is_empty()
    }

    fn reserve_cleanup(
        &self,
        registry: &super::RegistryState,
        session: &SessionId,
    ) -> Result<Option<tokio::sync::OwnedSemaphorePermit>, RuntimeManagerError> {
        if Self::cleanup_busy(registry, session) {
            return Err(error("Session is resident or busy"));
        }
        self.execution.reserve_idle_execution(session)
    }

    pub(crate) async fn cleanup_session(
        &self,
        session_id: SessionId,
        revision: String,
    ) -> Result<super::super::session::deletion::SessionDeleteResult, RuntimeManagerError> {
        self.delete_with_mode(&session_id, &revision, DeletionMode::UnusedOnly)
            .await
    }

    async fn deletion_conflict(
        &self,
        session: &SessionId,
        revision: &str,
    ) -> Option<super::super::session::deletion::SessionDeleteResult> {
        use super::super::session::deletion::SessionDeleteResult;
        match self.sessions.delete_preview(session).await {
            result @ (SessionDeleteResult::Blocked { .. }
            | SessionDeleteResult::NotFound { .. }) => Some(result),
            SessionDeleteResult::Preview { preview } if preview.target_revision != revision => {
                Some(SessionDeleteResult::Stale {
                    session_id: preview.session_id,
                    actual_revision: preview.target_revision,
                })
            }
            _ => None,
        }
    }

    async fn delete_with_mode(
        &self,
        session: &SessionId,
        revision: &str,
        mode: DeletionMode,
    ) -> Result<super::super::session::deletion::SessionDeleteResult, RuntimeManagerError> {
        if let Some(result) = self.deletion_conflict(session, revision).await {
            return Ok(result);
        }
        let workspace = self
            .execution_session_workspace(session)
            .await
            .map_err(error)?;
        self.require_workspace_retirement_authority(&workspace)
            .await
            .map_err(error)?;
        let (residents, endpoint) = {
            let catalog = self.sessions.catalog.lock().await;
            catalog.require_unbound(session).map_err(error)?;
            let mut registry = self.registry.0.lock().expect("registry mutex");
            let admission_permits = match mode {
                DeletionMode::RetireResidents => None,
                DeletionMode::UnusedOnly => {
                    let Ok(permit) = self.reserve_cleanup(&registry, session) else {
                        use super::super::session::deletion::{
                            DeletionBlocker, SessionDeleteResult,
                        };
                        return Ok(SessionDeleteResult::Blocked {
                            session_id: session.clone(),
                            reason: DeletionBlocker::ResourceConflict,
                        });
                    };
                    permit
                }
            };
            if !registry.retiring_sessions.insert(session.clone()) {
                return Err(error("Session retirement already owns admission"));
            }
            let endpoint = self.execution.close_session_admission(session);
            drop(admission_permits);
            registry.failed_submissions.retain(|_, flight| {
                let (owner, _) = flight.target.get().expect("failed initialization target");
                owner != session
            });
            (registry.session_entries(session), endpoint)
        };
        let mut search_fence = SearchFenceGuard::new(self.sessions.search_index(), session.clone());
        #[cfg(test)]
        if let Ok(snapshot) = self.sessions.read_session(session).await {
            self.probe(&snapshot.active_conversation_id)
                .after_delete_fence
                .park()
                .await;
        }
        if let Some(endpoint) = endpoint
            && let Err(failure) = endpoint.clone().settle().await
        {
            if endpoint.workspace_registration_id().is_some() {
                self.release_session_retirement(session);
                return Err(error(failure));
            }
            tracing::warn!(%session, %failure, "Client revocation is unconfirmed during deletion");
        }
        for id in residents {
            match self.retire(&id).await {
                Outcome::WriterAbsent(_) => {}
                Outcome::RetirementUnproven(error) => return Err(error),
                Outcome::Resident(_) => unreachable!("retirement joins every published writer"),
            }
        }
        let result = self
            .session_controller()
            .delete_session(session, revision)
            .await
            .map_err(error);
        if matches!(
            &result,
            Ok(
                super::super::session::deletion::SessionDeleteResult::Deleted { .. }
                    | super::super::session::deletion::SessionDeleteResult::CommittedCleanupPending { .. }
                    | super::super::session::deletion::SessionDeleteResult::CommittedDurabilityUncertain { .. }
                    | super::super::session::deletion::SessionDeleteResult::NotFound { .. }
            )
        ) {
            search_fence.keep_fenced();
            if !matches!(&result, Ok(super::super::session::deletion::SessionDeleteResult::CommittedDurabilityUncertain { .. })) {
                self.schedule_target_deleted(session).await;
            }
            self.applications.forget(session.as_ref());
            self.sessions
                .configuration_bindings
                .lock()
                .expect("Session configuration bindings")
                .remove(session);
            self.execution.retire(session);
        }
        if !matches!(
            result,
            Ok(super::super::session::deletion::SessionDeleteResult::CommittedDurabilityUncertain { .. })
        ) {
            self.release_session_retirement(session);
        }
        result
    }

    pub(crate) async fn recover_session_deletion(
        &self,
        session: &SessionId,
    ) -> Result<super::super::session::deletion::SessionDeleteResult, RuntimeManagerError> {
        use super::super::session::deletion::SessionDeleteResult;
        let observed = self.sessions.delete_preview(session).await;
        if !matches!(
            observed,
            SessionDeleteResult::CommittedCleanupPending { .. }
                | SessionDeleteResult::CommittedDurabilityUncertain { .. }
                | SessionDeleteResult::NotFound { .. }
        ) {
            return Ok(observed);
        }
        self.sessions.search_index().fence_deleting_session(session);
        if !self
            .registry
            .0
            .lock()
            .expect("registry mutex")
            .session_entries(session)
            .is_empty()
        {
            return Err(error(
                "writer retirement must be proven before deletion recovery",
            ));
        }
        if let Some(endpoint) = self.execution.close_session_admission(session)
            && let Err(failure) = endpoint.settle().await
        {
            tracing::warn!(%session, %failure, "Client revocation is unconfirmed during deletion recovery");
        }
        let result = if matches!(observed, SessionDeleteResult::NotFound { .. }) {
            self.sessions.confirm_deletion_absence(session).await
        } else {
            self.session_controller().recover_deletion(session).await
        };
        if matches!(
            result,
            SessionDeleteResult::Deleted { .. }
                | SessionDeleteResult::NotFound { .. }
                | SessionDeleteResult::CommittedCleanupPending { .. }
        ) {
            self.schedule_target_deleted(session).await;
            self.release_session_retirement(session);
            self.execution.retire(session);
        }
        Ok(result)
    }
}

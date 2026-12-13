//! Session admission and provisional context settlement on the shared Client.

use super::{Claim, LocalExecutionEndpoint, Slot};
use crate::local_runtime::{
    configuration::{AdmittedSessionConfig, SessionConfigInput},
    session::{SessionError, SessionId, SessionPersistentState},
    session_runtime_manager::{RuntimeManagerError, SessionRuntimeManager, error},
};
use crate::scheduler::ScheduleBinding;
use std::{path::Path, sync::Arc};
use tokio_util::task::TaskTracker;

#[derive(Default)]
pub(in crate::local_runtime::session_runtime_manager) struct LocalSessions {
    tasks: TaskTracker,
    scheduled_creation: tokio::sync::Mutex<()>,
}

pub(in crate::local_runtime::session_runtime_manager) struct PendingClient {
    pub session: SessionId,
    claim: Arc<Slot>,
    lane: rustx_execution_server::ControlHandle,
    endpoint: Arc<LocalExecutionEndpoint>,
}

impl std::fmt::Debug for PendingClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingClient")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl PendingClient {
    pub fn endpoint(&self) -> &Arc<LocalExecutionEndpoint> {
        &self.endpoint
    }

    pub fn hook_scope(&self) -> super::SessionExecutionScope {
        super::SessionExecutionScope::for_client(self.session.clone(), self.endpoint().clone())
    }
    pub fn admit(&self) -> Result<(), SessionError> {
        if !self.endpoint.dispatch_open()
            || self
                .endpoint
                .with_live_control_lane(&self.lane, || ())
                .is_none()
        {
            return Err(creation_error(
                "the Session execution context is unavailable",
            ));
        }
        Ok(())
    }
}

impl SessionRuntimeManager {
    /// Keep the Client claim through catalog publication even if the delivery
    /// waiter disappears. Concurrent first triggers recheck the same receipt
    /// before opening a Client or allocating any Conversation storage.
    pub(crate) async fn create_scheduled_session(
        &self,
        id: &SessionId,
        settings: SessionPersistentState,
        workspace_id: Option<uuid::Uuid>,
    ) -> Result<ScheduleBinding, RuntimeManagerError> {
        let owner = self.clone();
        let id = id.clone();
        self.execution
            .local
            .tasks
            .spawn(async move {
                let _creation = owner.execution.local.scheduled_creation.lock().await;
                if let Some(binding) = owner
                    .sessions
                    .catalog
                    .lock()
                    .await
                    .scheduled_root_binding(&id)
                    .map_err(error)?
                {
                    return Ok(binding);
                }
                let created = owner
                    .create_session_inner(settings, Vec::new(), None, Some((&id, workspace_id)))
                    .await
                    .map_err(error)?;
                if created.durability_diagnostic.is_some() {
                    owner
                        .sessions
                        .catalog
                        .lock()
                        .await
                        .confirm_catalog_durability()
                        .map_err(error)?;
                }
                Ok(ScheduleBinding {
                    session_id: created.session.id,
                    node_id: created.session.active_node,
                    conversation_id: created.session.active_conversation_id,
                })
            })
            .await
            .map_err(error)?
    }

    pub(in crate::local_runtime::session_runtime_manager) async fn prepare_local_session(
        &self,
        input: &SessionConfigInput,
        scheduled: Option<(&SessionId, Option<uuid::Uuid>)>,
    ) -> Result<(PendingClient, AdmittedSessionConfig), SessionError> {
        let registration = self
            .require_registered_workspace(&input.cwd)
            .map_err(creation_error)?;
        if let Some((_, Some(id))) = scheduled
            && registration.id != id
        {
            return Err(creation_error("scheduled Workspace registration changed"));
        }
        crate::local_runtime::configuration::capture::storage_disjoint(
            self.configuration.runtime_root(),
            &registration.path,
        )
        .map_err(creation_error)?;
        if input.authoring.is_empty() {
            self.workspace_observation(registration.id)
                .await
                .map_err(creation_error)?;
        }
        let session = scheduled.map_or_else(SessionId::generate, |(id, _)| id.clone());
        let claim = {
            let registry = self.registry.0.lock().expect("registry mutex");
            if registry.draining {
                return Err(creation_error("local Session admission closed"));
            }
            self.execution.claim(&session, input.cwd.clone())
        }
        .map_err(creation_error)?;
        let Claim::Create(claim) = claim else {
            return Err(creation_error("Session identity already claimed"));
        };
        let pending = self
            .start_registered_session(session, claim, registration, None)
            .await
            .map_err(creation_error)?;
        let owner = self.clone();
        let input = input.clone();
        let endpoint = pending.endpoint().clone();
        let pending_lane = pending.lane.clone();
        let captured = tokio::task::spawn_blocking(move || {
            owner.repair_user_source();
            owner.repair_bound_workspace(&endpoint);
            for _ in 0..3 {
                let cut = owner.applications.lock().source_cut(&input.cwd);
                let capture = owner.configuration.capture_session_application(
                    &input,
                    &owner.credentials,
                    Some(&endpoint),
                );
                let mut application = owner.applications.lock();
                if application.source_cut(&input.cwd) == cut {
                    return endpoint
                        .with_live_control_lane(&pending_lane, || {
                            application.initial_registered_binding(
                                &endpoint,
                                &input,
                                &owner.credentials,
                                capture,
                                false,
                            )
                        })
                        .ok_or_else(|| {
                            "the Session execution context is unavailable".to_owned()
                        })?;
                }
            }
            Err("configuration sources changed during Session creation; retry the operation".into())
        })
        .await
        .map_err(creation_error)
        .and_then(|result| result.map_err(creation_error));
        match captured {
            Ok(capture) => Ok((pending, capture)),
            Err(error) => {
                self.discard_local_session(pending).await;
                Err(error)
            }
        }
    }

    /// The residency owner gets the newly launched Client until runtime
    /// admission. A previously admitted Client stays with its existing owner.
    pub(in crate::local_runtime::session_runtime_manager) async fn prepare_resumed_local_session(
        &self,
        flight: &super::super::Flight,
        session: &SessionId,
        cwd: &Path,
    ) -> Result<(), RuntimeManagerError> {
        if flight
            .with_admission(self, || self.execution.configuration_endpoint(session))?
            .is_some()
        {
            return Ok(());
        }
        let workspace_id = self.sessions.catalog.lock().await.workspace_id(session);
        let registration = if let Some(id) = workspace_id {
            self.workspace_by_id(id).map_err(error)?
        } else {
            self.require_registered_workspace(cwd).map_err(error)?
        };
        flight
            .local_admission
            .starting
            .store(true, std::sync::atomic::Ordering::Release);
        let claim = self.claim_persisted_execution(session, Some(cwd)).await?;
        let Claim::Create(claim) = claim else {
            return Ok(());
        };
        #[cfg(test)]
        {
            let hooks = self.configuration.test_hooks.clone();
            tokio::task::spawn_blocking(move || hooks.reach("before_resumed_client_preparation"))
                .await
                .map_err(error)?;
        }
        let pending = self
            .start_registered_session(session.clone(), claim, registration, Some(flight))
            .await?;
        let mut owned = flight
            .local_admission
            .pending
            .lock()
            .expect("local runtime admission");
        *owned = Some(Box::new(super::super::lifecycle::PendingLocalRuntime {
            client: pending,
            configuration: None,
        }));
        Ok(())
    }

    pub(crate) async fn session_file_endpoint(
        &self,
        session: &SessionId,
    ) -> Result<Arc<LocalExecutionEndpoint>, RuntimeManagerError> {
        if let Ok(endpoint) = self.execution_endpoint(session) {
            return Ok(endpoint);
        }
        let (id, cwd) = {
            let catalog = self.sessions.catalog.lock().await;
            let (_, settings) = catalog.lineage(session, None).map_err(error)?;
            (catalog.workspace_id(session), settings.cwd)
        };
        let registration = match id {
            Some(id) => self.workspace_by_id(id),
            None => self.require_registered_workspace(&cwd),
        }
        .map_err(error)?;
        self.open_initial_workspace_session(session.clone(), registration)
            .await?;
        self.execution_endpoint(session)
    }

    pub(crate) async fn open_initial_workspace_session(
        &self,
        session: SessionId,
        registration: crate::local_runtime::environment::workspaces::WorkspaceRegistration,
    ) -> Result<(), RuntimeManagerError> {
        let claim = self
            .claim_persisted_execution(&session, Some(&registration.path))
            .await?;
        match claim {
            Claim::Create(claim) => {
                self.start_registered_session(session, claim, registration, None)
                    .await?;
            }
            Claim::Existing(endpoint) if endpoint.control().is_some() => {}
            Claim::Existing(_) => return Err(error("the admitted Client is disconnected")),
        }
        Ok(())
    }

    async fn start_registered_session(
        &self,
        session: SessionId,
        claim: Arc<Slot>,
        row: crate::local_runtime::environment::workspaces::WorkspaceRegistration,
        flight: Option<&super::super::Flight>,
    ) -> Result<PendingClient, RuntimeManagerError> {
        let owner = self.clone();
        let result = async {
            if let Some(flight) = flight {
                flight.with_admission(self, || Ok(()))?;
            }
            let machine = self.workspace_machine().await.map_err(error)?;
            let context_session = rustx_execution_protocol::SessionId::new(session.as_str());
            let slot = claim.clone();
            let initialization = flight.map(|flight| flight.initialization.clone());
            let cancelled = tokio_util::sync::CancellationToken::new();
            let _cancel_on_drop = cancelled.clone().drop_guard();
            let preparing = session.clone();
            let endpoint = tokio::task::spawn_blocking(move || {
                let result =
                    owner.open_registered_session(&machine, context_session, &row, &slot, || {
                        cancelled.is_cancelled()
                            || initialization
                                .as_ref()
                                .is_some_and(|init| init.is_retiring())
                    });
                // A dropped waiter cannot retire a failed preparation itself.
                // This worker owns the only possible publication for this slot.
                if result.is_err() {
                    slot.close_admission(None);
                    owner.execution.retire_claim(&preparing, Some(&slot));
                }
                result
            })
            .await
            .map_err(error)?
            .map_err(error)?;
            let control = || {
                endpoint
                    .control()
                    .ok_or_else(|| error("the admitted Client disconnected"))
            };
            let lane =
                flight.map_or_else(control, |flight| flight.with_admission(self, control))?;
            Ok(PendingClient {
                session: session.clone(),
                claim: claim.clone(),
                lane,
                endpoint,
            })
        }
        .await;
        if result.is_err() {
            if let Some(endpoint) = claim.close_admission(None) {
                let _ = endpoint.settle().await;
            }
            self.execution.retire_claim(&session, Some(&claim));
            if let Some(flight) = flight {
                flight.with_admission(self, || Ok(()))?;
            }
        }
        result
    }

    pub(in crate::local_runtime::session_runtime_manager) async fn discard_local_session(
        &self,
        pending: PendingClient,
    ) {
        pending.claim.close_admission(None);
        if let Err(error) = pending.endpoint.settle().await {
            tracing::warn!(%error, session = %pending.session, "Client context settlement is unconfirmed");
        }
        self.execution
            .retire_claim(&pending.session, Some(&pending.claim));
    }

    /// A terminal residency failure is published only after the new Client
    /// settles. The Host also joins this task if the initiating load vanished.
    pub(in crate::local_runtime::session_runtime_manager) fn settle_failed_local_load(
        &self,
        pending: PendingClient,
        publish: impl FnOnce() + Send + 'static,
    ) {
        // Close admission before handing the physical wait off to another task.
        pending.claim.close_admission(None);
        let owner = self.clone();
        self.execution.local.tasks.spawn(async move {
            owner.discard_local_session(pending).await;
            publish();
        });
    }

    pub(crate) async fn join_local_sessions(&self) {
        self.execution.local.tasks.close();
        self.execution.local.tasks.wait().await;
    }
}

fn creation_error(error: impl std::fmt::Display) -> SessionError {
    SessionError::Catalog {
        detail: format!("local Session execution: {error}"),
    }
}

use super::super::fleet::{self, Fleet, FleetAction, FleetCommand, FleetOutcome};
use super::{
    ConversationId, RuntimeManagerError, RuntimeRegistry, SessionId, SessionRuntimeManager, error,
};
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct FleetManager {
    pub(super) authorities: Arc<super::super::peer::Authorities>,
    pub(super) catalog: Arc<tokio::sync::Mutex<super::super::session::SessionCatalog>>,
    pub(super) registry: Arc<dyn Fn() -> Option<Arc<RuntimeRegistry>> + Send + Sync>,
    pub(super) fleet_delivery: Arc<super::fleet_delivery::Delivery>,
}

impl FleetManager {
    pub(crate) async fn publication_catalog(&self) -> super::super::session::SessionCatalog {
        self.catalog.lock().await.clone()
    }

    pub(crate) async fn create(
        &self,
        session: &SessionId,
        conversation: &ConversationId,
        operation: &str,
        creation: fleet::FleetCreation,
    ) -> Result<FleetOutcome, String> {
        let registry = (self.registry)().ok_or("Fleet runtime unavailable")?;
        let catalog = self.catalog.lock().await;
        if fleet::has_creation_receipt(&catalog.product, session, conversation)? {
            return fleet::creation_receipt(
                &catalog.product,
                session,
                conversation,
                operation,
                &creation,
            );
        }
        let validation = validate_join(&catalog, &registry, session, conversation);
        fleet::create_and_join(
            &catalog.product,
            session,
            conversation,
            operation,
            &creation,
            validation,
        )
    }

    pub(crate) async fn manage(
        &self,
        grant: &fleet::FleetAuthority,
        operation: &str,
        expected_revision: &str,
        management: fleet::FleetManagement,
    ) -> Result<FleetOutcome, String> {
        let registry = (self.registry)().ok_or("Fleet runtime unavailable")?;
        let catalog = self.catalog.lock().await;
        let validation = match &management {
            fleet::FleetManagement::Invite {
                session_id,
                conversation_id,
            } => validate_join(&catalog, &registry, session_id, conversation_id),
            _ => Ok(()),
        };
        let root = catalog.product.clone();
        let result = fleet::manage(
            &root,
            grant,
            operation,
            expected_revision,
            management,
            validation,
        )?;
        drop(catalog);
        self.fleet_delivery.changed.notify_one();
        match result {
            fleet::ManagementResult::Committed(outcome) => Ok(outcome),
            fleet::ManagementResult::Closing(intent) => self.finish_close(&root, intent).await,
        }
    }
}

pub(super) fn validate_join(
    catalog: &super::super::session::SessionCatalog,
    registry: &RuntimeRegistry,
    session: &SessionId,
    conversation: &ConversationId,
) -> Result<(), String> {
    let (node, _) = catalog
        .lineage(session, None)
        .map_err(|_| "Session is unavailable")?;
    if node.archived || &node.conversation_id != conversation {
        return Err("Fleet membership requires the current unarchived Conversation".into());
    }
    let state = registry.0.lock().expect("registry mutex");
    state
        .check_session(session, conversation)
        .map_err(|_| "Session is unavailable")?;
    if state
        .session_entries(session)
        .iter()
        .any(|id| id != conversation)
    {
        return Err("Another Conversation holds storage access".into());
    }
    Ok(())
}

impl SessionRuntimeManager {
    pub(crate) fn fleet_manager(&self) -> FleetManager {
        let registry = Arc::downgrade(&self.registry);
        FleetManager {
            authorities: self.sessions.authorities.clone(),
            catalog: self.sessions.catalog.clone(),
            registry: Arc::new(move || registry.upgrade()),
            fleet_delivery: self.fleet_delivery.clone(),
        }
    }
    /// Create a stopped Fleet and join the selected Root from a user command.
    ///
    /// # Errors
    /// Returns an error if the selected conversation cannot join or the operation
    /// conflicts with a previously recorded command.
    pub async fn fleet_create(
        &self,
        session: &SessionId,
        conversation: &ConversationId,
        operation: &str,
        creation: fleet::FleetCreation,
    ) -> Result<FleetOutcome, String> {
        self.fleet_manager()
            .create(session, conversation, operation, creation)
            .await
    }

    pub(crate) async fn fleet_command(
        &self,
        command: FleetCommand,
    ) -> Result<FleetOutcome, String> {
        let result = self.apply_fleet_command(command).await;
        self.fleet_delivery.changed.notify_one();
        result
    }

    pub(crate) async fn fleet_task(
        &self,
        fleet: &str,
        request: fleet::FleetTaskRequest,
    ) -> Result<fleet::FleetTaskResult, fleet::TaskError> {
        let root = self.sessions.catalog.lock().await.product.clone();
        fleet::task_request(&root, fleet, None, request)
    }

    pub(crate) async fn fleet_card(
        &self,
        fleet: &str,
        request: fleet::FleetCardRequest,
    ) -> Result<fleet::FleetCardResult, String> {
        let root = self.sessions.catalog.lock().await.product.clone();
        fleet::card_request(&root, &self.fleet_observer(), fleet, None, request)
    }

    pub(crate) async fn fleet_board(
        &self,
        fleet: &str,
        before: Option<&str>,
    ) -> Result<fleet::BoardPage, String> {
        fleet::page(&self.sessions.catalog.lock().await.product, fleet, before)
    }

    pub(super) async fn ordinary_fleet_command(
        &self,
        command: FleetCommand,
    ) -> Result<FleetOutcome, String> {
        let catalog = self.sessions.catalog.lock().await;
        fleet::execute(
            fleet::FleetContext {
                root: &catalog.product,
                catalog: Some(&catalog),
            },
            &command,
            || {
                let FleetAction::Join {
                    session_id: session,
                    conversation_id: conversation,
                    ..
                } = &command.action
                else {
                    return Ok(());
                };
                validate_join(&catalog, &self.registry, session, conversation)
            },
        )
    }

    pub(crate) async fn fleet_receipt(
        &self,
        command: &FleetCommand,
    ) -> Result<Option<FleetOutcome>, String> {
        fleet::command_receipt(&self.sessions.catalog.lock().await.product, command)
    }

    pub(crate) async fn fleet_list(&self) -> Result<Vec<Fleet>, String> {
        fleet::list(&self.sessions.catalog.lock().await.product)
    }

    pub(super) async fn binding_claim(
        &self,
        session: &SessionId,
        id: &ConversationId,
    ) -> Result<
        tokio::sync::MutexGuard<'_, super::super::session::SessionCatalog>,
        RuntimeManagerError,
    > {
        let catalog = self.sessions.catalog.lock().await;
        if self
            .sessions
            .authorities
            .binding(session)
            .map_err(error)?
            .is_some_and(|bound| &bound != id)
        {
            return Err(error("Fleet membership binds a different Conversation"));
        }
        Ok(catalog)
    }

    /// Fence admission before checking the selected source. A history-only
    /// branch may have no resident runtime. An attached switch must match it.
    pub(crate) async fn begin_switch(
        &self,
        session: &SessionId,
        expected: Option<(&ConversationId, super::RuntimeIncarnationId)>,
    ) -> Result<(impl Drop + use<>, Option<crate::runtime::SessionDriver>), RuntimeManagerError>
    {
        let (guard, resident) = {
            let catalog = self.sessions.catalog.lock().await;
            catalog.require_unbound(session).map_err(error)?;
            let mut state = self.registry.0.lock().expect("registry mutex");
            let resident = match state.by_session.get(session) {
                None if expected.is_none() => None,
                Some(id) => match state.entries.get(id) {
                    Some(super::Entry::Loaded(runtime))
                        if expected
                            .is_none_or(|source| source == (id, runtime.identity.incarnation)) =>
                    {
                        Some(runtime.clone())
                    }
                    _ => return Err(RuntimeManagerError::StaleIncarnation),
                },
                None => return Err(RuntimeManagerError::StaleIncarnation),
            };
            if !state.retiring_sessions.insert(session.clone()) {
                return Err(error("Session retirement already owns admission"));
            }
            (
                SwitchGuard(self.registry.clone(), session.clone()),
                resident,
            )
        };
        let Some(resident) = resident else {
            return Ok((guard, None));
        };
        let runtime = resident
            .shutdown_runtime()
            .ok_or(RuntimeManagerError::StaleIncarnation)?;
        runtime
            .idle_epoch()
            .map_err(|reason| error(format!("Thread is busy: {reason:?}")))?;
        Ok((guard, runtime.has_input_hooks().then_some(runtime)))
    }
}

struct SwitchGuard(Arc<RuntimeRegistry>, SessionId);

impl Drop for SwitchGuard {
    fn drop(&mut self) {
        self.0
            .0
            .lock()
            .expect("registry mutex")
            .retiring_sessions
            .remove(&self.1);
    }
}

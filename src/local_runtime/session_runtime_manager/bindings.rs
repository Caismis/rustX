use super::super::fleet::{self, Fleet, FleetAction, FleetCommand, FleetOutcome};
use super::{
    ConversationId, RuntimeManagerError, RuntimeRegistry, SessionId, SessionRuntimeManager, error,
};
use std::sync::Arc;

impl SessionRuntimeManager {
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
    ) -> Result<fleet::FleetTaskResult, String> {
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
        fleet::execute(&catalog.product, &command, || {
            let FleetAction::Join {
                session_id: session,
                conversation_id: conversation,
                ..
            } = &command.action
            else {
                return Ok(());
            };
            let (node, _) = catalog
                .lineage(session, None)
                .map_err(|_| "Session is unavailable")?;
            if node.archived || &node.conversation_id != conversation {
                return Err("Fleet membership requires the current unarchived Conversation".into());
            }
            let state = self.registry.0.lock().expect("registry mutex");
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
        })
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
        if fleet::binding(&catalog.product, session)
            .map_err(error)?
            .is_some_and(|bound| &bound != id)
        {
            return Err(error("Fleet membership binds a different Conversation"));
        }
        Ok(catalog)
    }

    pub(crate) async fn begin_switch(
        &self,
        session: &SessionId,
    ) -> Result<impl Drop + use<>, RuntimeManagerError> {
        let catalog = self.sessions.catalog.lock().await;
        catalog.require_unbound(session).map_err(error)?;
        let mut state = self.registry.0.lock().expect("registry mutex");
        if !state.retiring_sessions.insert(session.clone()) {
            return Err(error("Session retirement already owns admission"));
        }
        Ok(SwitchGuard(self.registry.clone(), session.clone()))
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

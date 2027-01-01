use super::control::agent_control_error;
use super::history::validate_transcript_page_limit;
use super::{Arc, ClientInner, ViewError};

impl ClientInner {
    pub(in crate::session_view) fn agent_registry(
        &self,
    ) -> Result<&crate::runtime::subagent::SubagentRegistry, ViewError> {
        self.runtime
            .as_ref()
            .and_then(|r| r.subagent_registry())
            .ok_or_else(|| ViewError::InvalidState {
                message: "Agent registry unavailable".into(),
            })
    }

    pub(in crate::session_view) fn agent_view(
        &self,
        id: &crate::runtime::identity::AgentId,
    ) -> Result<super::super::snapshot::ViewAgent, ViewError> {
        let registry = self.agent_registry()?;
        let (agent, activation) =
            registry
                .agent_snapshot_with_activation(id)
                .ok_or_else(|| ViewError::UnknownAgent {
                    agent_id: id.clone(),
                })?;
        Ok(super::super::projection::views::agent_view(
            &agent,
            &activation,
        ))
    }

    pub(in crate::session_view) fn child_view(
        &self,
        id: &crate::runtime::identity::AgentId,
    ) -> Result<super::super::snapshot::ViewAgent, ViewError> {
        use crate::runtime::subagent::{AgentState, SubagentPublication, SubagentState};
        let registry = self.agent_registry()?;
        if registry.agent_snapshot(id).is_some() {
            return self.agent_view(id);
        }
        let child =
            registry
                .workflow_inspection_snapshot(id)
                .ok_or_else(|| ViewError::UnknownAgent {
                    agent_id: id.clone(),
                })?;
        let state = if child.is_settled() {
            AgentState::Inactive
        } else if child.state.is_terminal()
            || child.settlement.publication == SubagentPublication::Abandoned
        {
            AgentState::Unavailable
        } else if child.state == SubagentState::Running {
            AgentState::Active
        } else {
            AgentState::Stopping
        };
        Ok(super::super::projection::views::activation_view(
            &child,
            state,
            child.state.is_active().then(|| child.subagent_id.clone()),
            &child.agent,
        ))
    }

    pub(crate) async fn agent_statistics(
        self: &Arc<Self>,
        id: &crate::runtime::identity::AgentId,
    ) -> Result<crate::observation::statistics::AgentStatistics, ViewError> {
        let owner = Arc::clone(self);
        let id = id.clone();
        tokio::task::spawn_blocking(move || owner.read_agent_statistics(&id))
            .await
            .map_err(|_| ViewError::RuntimeFailure {
                message: "Agent statistics reader failed".to_owned(),
            })?
    }

    pub(super) fn read_agent_statistics(
        &self,
        id: &crate::runtime::identity::AgentId,
    ) -> Result<crate::observation::statistics::AgentStatistics, ViewError> {
        let agent = self.child_view(id)?;
        let store = self
            .agent_registry()?
            .transcript_store(&agent.activation_id)
            .map_err(|error| match error {
                crate::runtime::subagent::SubagentTranscriptError::Unknown(subagent_id) => {
                    ViewError::UnknownSubagent { subagent_id }
                }
                crate::runtime::subagent::SubagentTranscriptError::Unavailable(message) => {
                    ViewError::RuntimeFailure { message }
                }
            })?;
        let failed = ViewError::observation_store_error;
        let through = store.presentation_frontier().map_err(failed)?;
        crate::observation::statistics::read(&store, through, || {
            self.agent_registry()
                .ok()?
                .execution_started_at(&agent.activation_id)
        })
        .map_err(failed)
    }

    pub(crate) async fn agent_answer(
        &self,
        id: &crate::runtime::identity::AgentId,
        activation: &crate::runtime::identity::SubagentId,
    ) -> Result<serde_json::Value, ViewError> {
        crate::tools::native::agents::answer(self.agent_registry()?, id, activation)
            .await
            .map_err(|message| ViewError::InvalidState { message })
    }

    pub(crate) fn agent_status(
        &self,
        id: &crate::runtime::identity::AgentId,
    ) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        if self.agent_registry()?.agent_snapshot(id).is_some() {
            return self.domain_page(&format!("agents.{id}"), 0, 32);
        }
        let child = self.child_view(id)?;
        let cut = self.lock_published_state().projection.checkpoint_read_cut();
        Ok(crate::session_view::checkpoint::CheckpointPage {
            read_cut: cut,
            domain: format!("workflow_children.{}", child.activation_id),
            total: 1,
            items: vec![super::read::collection_page_item(&child, id.to_string(), 0)],
            next_offset: None,
            collections: Vec::new(),
        })
    }

    pub(crate) fn agent_list(
        &self,
    ) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        self.domain_page("agents", 0, 32)
    }

    pub(crate) fn check_agent_message_target(
        &self,
        id: &crate::runtime::identity::AgentId,
    ) -> Result<(), ViewError> {
        self.agent_registry()?
            .check_message_target(id)
            .map_err(|error| agent_control_error(id, error))
    }

    pub(crate) async fn agent_send_message(
        &self,
        id: &crate::runtime::identity::AgentId,
        message: String,
        attachments: Vec<rustx_transcript::message::content::UploadedFileRef>,
    ) -> Result<crate::runtime::subagent::AgentMessageAccepted, ViewError> {
        self.ensure_writable_runtime()?;
        let approval_mode = self
            .lock_published_state()
            .projection
            .base_snapshot()
            .effective_approval_mode;
        let resources = self
            .runtime
            .as_ref()
            .ok_or_else(|| ViewError::InvalidState {
                message: "Agent registry unavailable".into(),
            })?
            .runtime_resources();
        let permissions =
            crate::runtime::subagent::ActivationPermissions::capture(approval_mode, &resources);
        self.agent_registry()?
            .send_message_with_attachments(
                id,
                &message,
                &attachments,
                rustx_events::runtime::subagent::AgentActivationOrigin::ClientControl,
                permissions,
                rustx_transcript::runtime::cancellation::CancellationSignal::new(),
            )
            .await
            .map_err(|error| agent_control_error(id, error))
    }

    pub(crate) fn agent_interrupt_intent(
        &self,
        id: &crate::runtime::identity::AgentId,
    ) -> Result<Option<crate::runtime::identity::SubagentId>, ViewError> {
        self.ensure_writable_runtime()?;
        self.agent_registry()?
            .interrupt_agent_intent(id)
            .map_err(|error| agent_control_error(id, error))
    }

    pub(crate) fn admit_agent_wait(
        &self,
        id: &crate::runtime::identity::AgentId,
    ) -> Result<
        futures_util::future::BoxFuture<
            'static,
            Result<crate::session_view::types::AgentWait, ViewError>,
        >,
        ViewError,
    > {
        let wait = self.agent_registry()?.wait_agent(id);
        let id = id.clone();
        Ok(Box::pin(async move {
            let result = wait
                .await
                .map_err(|error| agent_control_error(&id, error))?;
            let outcome = result.outcome.as_ref().map(|snapshot| snapshot.state);
            Ok(crate::session_view::types::AgentWait {
                agent_id: result.agent_id,
                activation_id: result.activation_id,
                outcome,
            })
        }))
    }

    pub(crate) async fn agent_wait(
        &self,
        id: &crate::runtime::identity::AgentId,
    ) -> Result<crate::session_view::types::AgentWait, ViewError> {
        self.admit_agent_wait(id)?.await
    }

    pub(super) fn agent_reading_store(
        &self,
        id: &crate::runtime::identity::AgentId,
    ) -> Result<rustx_session::SessionReader, ViewError> {
        let registry = self.agent_registry()?;
        let agent = self.child_view(id)?;
        registry
            .transcript_store(&agent.activation_id)
            .map_err(|error| match error {
                crate::runtime::subagent::SubagentTranscriptError::Unknown(subagent_id) => {
                    ViewError::UnknownSubagent { subagent_id }
                }
                crate::runtime::subagent::SubagentTranscriptError::Unavailable(message) => {
                    ViewError::RuntimeFailure {
                        message: format!("subagent history unavailable: {message}"),
                    }
                }
            })
    }

    pub(crate) fn agent_turns(
        &self,
        id: &crate::runtime::identity::AgentId,
        offset: Option<usize>,
        limit: usize,
    ) -> Result<crate::observation::turn::ObservedTurnPage, ViewError> {
        validate_transcript_page_limit(limit)?;
        self.agent_reading_store(id)?
            .observation_turns(None, offset.map(|value| value as u64), limit)
            .map_err(ViewError::observation_store_error)
    }

    pub(crate) fn agent_transcript_window(
        &self,
        id: &crate::runtime::identity::AgentId,
        at: &rustx_session::reading::ConversationWindowAt,
        limit: usize,
    ) -> Result<crate::session_view::snapshot::ConversationWindow, ViewError> {
        validate_transcript_page_limit(limit)?;
        super::super::history_observation::window(&self.agent_reading_store(id)?, at, limit, false)
            .map_err(ViewError::observation_store_error)
    }

    pub(crate) fn agent_file_workspace(
        &self,
        id: &crate::runtime::identity::AgentId,
    ) -> Result<std::path::PathBuf, ViewError> {
        self.agent_registry()?
            .agent_workspace(id)
            .ok_or_else(|| ViewError::InvalidState {
                message: "child workspace unavailable".into(),
            })
    }

    pub(crate) fn agent_file_reference(
        &self,
        id: &crate::runtime::identity::AgentId,
        locator: &rustx_observation::content::CanonicalContentLocator,
        index: usize,
    ) -> Result<rustx_transcript::tools::session_files::SessionFileReference, ViewError> {
        let agent = self.child_view(id)?;
        let store = self
            .agent_registry()?
            .transcript_store(&agent.activation_id)
            .map_err(|_| ViewError::InvalidState {
                message: "child history unavailable".into(),
            })?;
        let index = u64::try_from(index).map_err(|_| ViewError::InvalidRange)?;
        let selected = store
            .observation_file_delivery(locator, index)
            .map_err(ViewError::observation_store_error)?;
        if selected.cut.read.conversation_id != agent.child_conversation_id
            || selected.file.scope.conversation_id != agent.child_conversation_id
        {
            return Err(ViewError::InvalidState {
                message: "delivery does not belong to this child".into(),
            });
        }
        let current = self.child_view(id)?;
        let durable = |state| {
            matches!(
                state,
                crate::runtime::subagent::AgentState::Inactive
                    | crate::runtime::subagent::AgentState::Unavailable
            )
        };
        if current.activation_id != agent.activation_id
            || current.child_conversation_id != agent.child_conversation_id
            || durable(current.state) != durable(agent.state)
        {
            return Err(ViewError::ReadCutExpired);
        }
        Ok(selected.file)
    }

    pub(crate) fn agent_artifact_read(
        &self,
        id: &crate::runtime::identity::AgentId,
        artifact_id: &crate::runtime::identity::ArtifactId,
    ) -> Result<crate::tools::artifacts::ArtifactReadHandle, ViewError> {
        let agent = self.child_view(id)?;
        let registry = self.agent_registry()?;
        let _store = registry
            .transcript_store(&agent.activation_id)
            .map_err(|_| ViewError::InvalidState {
                message: "child history unavailable".into(),
            })?;
        let root = registry.agent_artifact_root();
        crate::tools::ArtifactStore::open_owned_reader(
            &root,
            &agent.child_conversation_id,
            artifact_id,
        )
        .map_err(|_| ViewError::InvalidState {
            message: "child artifact unavailable".into(),
        })
    }
}

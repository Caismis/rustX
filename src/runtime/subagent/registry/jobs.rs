//! Session custody for child Bash. A physical Activation can borrow exactly one
//! leaf registry. Only the root has the directory of all descendant registries.

use std::io;
use std::sync::{Arc, PoisonError};

use super::SubagentRegistry;
use crate::runtime::identity::{AgentId, ConversationId, ToolExecutionId};
use crate::runtime::inbound::ConversationInboundMailbox;
use crate::runtime::local_storage::ConversationAccess;
use crate::runtime::subagent::{child_conversation_allocation_path, session_store_path};
use crate::runtime::types::{CancellationReason, ConversationLifecycle};
use crate::tools::artifacts::ArtifactStore;
use crate::tools::background::{
    BackgroundDurabilityFailureSink, BackgroundResources, ConversationBackgroundRegistry,
};
use crate::tools::managed_output::ManagedToolOutput;
use crate::tools::workspace::Workspace;

pub(super) struct JobSupervision {
    lifecycle: ConversationLifecycle,
    sink: Arc<dyn BackgroundDurabilityFailureSink>,
}

impl SubagentRegistry {
    pub(crate) fn install_job_supervision(
        &self,
        lifecycle: ConversationLifecycle,
        sink: Arc<dyn BackgroundDurabilityFailureSink>,
    ) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.job_supervision = Some(JobSupervision { lifecycle, sink });
    }

    pub(crate) fn job_owners(&self) -> Vec<ConversationBackgroundRegistry> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .job_owners
            .values()
            .cloned()
            .collect()
    }

    fn job_owner(&self, conversation: &ConversationId) -> Option<ConversationBackgroundRegistry> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .job_owners
            .get(conversation)
            .cloned()
    }

    pub(crate) fn supervised_job_ids(&self, conversation: &ConversationId) -> Vec<ToolExecutionId> {
        self.job_owner(conversation).map_or_else(Vec::new, |owner| {
            owner
                .active_snapshot()
                .into_iter()
                .map(|job| job.execution_id)
                .collect()
        })
    }

    /// Open on first use, after child composition has bound the durable store.
    /// A rolled-back spawn must never leave a registry or allocate output.
    pub(crate) fn child_job_owner(
        &self,
        conversation: &ConversationId,
        agent: &AgentId,
        workspace: &std::path::Path,
    ) -> io::Result<ConversationBackgroundRegistry> {
        if let Some(owner) = self.job_owner(conversation) {
            return Ok(owner);
        }
        let scope = self
            .execution_scope
            .clone()
            .ok_or(io::ErrorKind::NotConnected)?;
        let workspace = Workspace::for_session(workspace, scope).map_err(io::Error::other)?;
        let plan = &self.config.spawn;
        let root = &plan.product_root;
        let allocation =
            child_conversation_allocation_path(root.root(), &plan.session_id, conversation);
        let access = Arc::new(ConversationAccess::existing(root, &allocation)?);
        let database = access.confined(&session_store_path(root.root(), &plan.session_id))?;
        let store = crate::durable::SqliteConversationStore::recover_existing(
            conversation.clone(),
            &database,
            access.clone(),
        )
        .map_err(io::Error::other)?;
        let artifacts = ArtifactStore::new(
            conversation.clone(),
            &access.confined(&ArtifactStore::session_root(&database))?,
        )
        .map_err(io::Error::other)?
        .with_lifecycle(Some(access.clone()));
        let tool_output = ManagedToolOutput::new(conversation.clone(), &allocation)
            .map_err(io::Error::other)?
            .with_workspace_root(workspace.root())
            .with_lifecycle(Some(access));
        let mailbox = ConversationInboundMailbox::over_store(Arc::new(store));
        let owner = ConversationBackgroundRegistry::new(
            conversation.clone(),
            BackgroundResources {
                mailbox: mailbox.clone(),
                workspace,
                artifacts,
                tool_output,
                clock: self.config.clock.clone(),
                event_sink: None,
            },
        );
        owner
            .bind_job_owner(agent.clone(), Vec::new)
            .map_err(io::Error::other)?;
        let name = self
            .agent_task_name(agent)
            .map_or_else(|| "workflow".to_owned(), |name| name.to_string());
        owner.bind_supervisor(self.config.mailbox.clone(), name);
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(root) = &state.job_supervision {
            mailbox.bind_inactive(&root.lifecycle);
            owner.install_failure_sink(root.sink.clone());
        }
        if let Some(gate) = &state.durability_gate {
            owner.install_durability_gate(gate.clone());
        }
        Ok(state
            .job_owners
            .entry(conversation.clone())
            .or_insert(owner)
            .clone())
    }

    pub(crate) fn cancel_child_jobs(&self) {
        for owner in self.job_owners() {
            for job in owner.unsettled_snapshot() {
                owner.cancel_with_reason(&job.execution_id, CancellationReason::RuntimeShutdown);
            }
        }
    }

    pub(crate) async fn drain_child_jobs(
        &self,
    ) -> Vec<(ToolExecutionId, crate::tools::background::JobControlError)> {
        self.cancel_child_jobs();
        let mut failures = Vec::new();
        for owner in self.job_owners() {
            for job in owner.active_snapshot() {
                if let Err(error) = owner.wait_job(&job.execution_id).await {
                    failures.push((job.execution_id, error));
                }
            }
        }
        failures
    }
}

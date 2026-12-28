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

pub(super) struct TerminalGrants {
    pub(super) approval: crate::runtime::types::ApprovalMode,
    pub(super) roles: std::collections::BTreeSet<crate::runtime::subagent::SubagentName>,
}

pub(super) struct JobSupervision {
    lifecycle: ConversationLifecycle,
    sink: Arc<dyn BackgroundDurabilityFailureSink>,
}

impl SubagentRegistry {
    pub(crate) fn publish_terminal_grants(
        &self,
        resources: &crate::runtime::RuntimeResourceSnapshot,
        approval: crate::runtime::types::ApprovalMode,
    ) {
        let roles = resources
            .subagents()
            .definitions()
            .filter_map(|definition| {
                let profile = resources.resolved_agent(definition.name())?;
                (profile.terminal == crate::tools::types::TerminalPolicy::Background)
                    .then(|| definition.name().clone())
            })
            .collect();
        *self
            .terminal_grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(TerminalGrants { approval, roles });
    }

    pub(crate) fn background_authority(
        &self,
        spec: &crate::runtime::subagent::ipc::SubagentChildSpec,
    ) -> crate::tools::invocation::JobAuthority {
        let grants = self.terminal_grants.clone();
        let role = spec.resolved.agent.clone();
        let approval = spec.approval_mode;
        let background =
            spec.resolved.selection.terminal == crate::tools::types::TerminalPolicy::Background;
        Arc::new(move || {
            background
                && grants
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
                    .is_some_and(|current| {
                        current.approval == approval && current.roles.contains(&role)
                    })
        })
    }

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

    pub(super) fn validate_workflow_job_result(
        &self,
        conversation: &ConversationId,
        content: &str,
    ) -> Result<(), String> {
        let Some(owner) = self.job_owner(conversation) else {
            return Ok(());
        };
        let value = match serde_json::from_str(content) {
            Ok(serde_json::Value::Number(_)) | Err(_) => {
                serde_json::Value::String(content.trim().to_owned())
            }
            Ok(value) => value,
        };
        owner.validate_workflow_job_value(&value)
    }

    pub(super) fn cancel_workflow_jobs(
        &self,
        conversation: &ConversationId,
        reason: CancellationReason,
    ) -> Option<ConversationBackgroundRegistry> {
        let owner = self.job_owner(conversation)?;
        for job in owner.unsettled_snapshot() {
            owner.cancel_with_reason(&job.execution_id, reason);
        }
        Some(owner)
    }

    /// The workflow child has finished and cannot submit more work. Unlike
    /// a resumable Agent, its private conversation has no later activation.
    pub(crate) async fn drain_workflow_jobs(&self, conversation: &ConversationId) -> bool {
        let Some(owner) =
            self.cancel_workflow_jobs(conversation, CancellationReason::ParentCancelled)
        else {
            return true;
        };
        let mut settled = true;
        for job in owner.active_snapshot() {
            settled &= owner.wait_job(&job.execution_id).await.is_ok();
        }
        settled
            && owner.job_list().is_ok_and(|jobs| {
                jobs.jobs
                    .iter()
                    .all(|job| job.status != crate::tools::background::JobStatus::OutcomeUnknown)
            })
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

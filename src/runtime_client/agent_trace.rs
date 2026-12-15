//! Child-owned Trace reads use the same durable projection as the root.
//! Registry identity chooses the store; callers never supply a child path or
//! substitute the parent's observation cursor. Reads remain valid after exit.
use super::{RuntimeClientError, RuntimeClientResult, host::ClientInner};
use crate::observation::trace::TraceCursor;
use crate::runtime::identity::AgentId;
use std::sync::Arc;

impl ClientInner {
    pub(crate) async fn agent_trace_locate_tool(
        self: &Arc<Self>,
        id: &AgentId,
        locator: super::trace::TraceToolLocator,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        self.agent_trace_locate_via_inspection(id, locator).await
    }

    pub(crate) async fn agent_trace_locate_workflow(
        self: &Arc<Self>,
        id: &AgentId,
        run_id: crate::runtime::workflow::WorkflowRunId,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        self.agent_trace_locate_workflow_via_inspection(id, run_id)
            .await
    }

    pub(crate) async fn agent_trace(
        self: &Arc<Self>,
        id: &AgentId,
        before: Option<TraceCursor>,
        limit: usize,
        records: Vec<TraceCursor>,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        self.agent_trace_via_inspection(id, before, limit, records)
            .await
    }

    pub(crate) async fn agent_trace_detail(
        self: &Arc<Self>,
        id: &AgentId,
        record_id: String,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        if record_id.len() > 256 {
            return Err(RuntimeClientError::InvalidRequest {
                message: "Trace record identity is too long".into(),
            });
        }
        let _ = super::trace_observation::detail_domain(&record_id)?;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        tokio::time::timeout_at(deadline, async {
            let permit = self.reserve_inspection()?;
            let agent = self.child_view(id)?;
            let registry = self.agent_registry()?.clone();
            let activation = agent.activation_id.clone();
            let expected_conversation = agent.child_conversation_id.clone();
            let mut page = super::agent_observation::physical_read(permit, move || {
                let store = registry
                    .transcript_store(&activation)
                    .map_err(|_| RuntimeClientError::ContentSourceUnavailable)?;
                let cut = super::trace_observation::history_cut(&store)?;
                if cut.conversation_id != expected_conversation || cut.activation_id.is_some() {
                    return Err(RuntimeClientError::ReadCutExpired);
                }
                super::trace_observation::history_detail(&store, &cut, &record_id)
            })
            .await?;
            let current = self.child_view(id)?;
            if current.activation_id != agent.activation_id
                || current.child_conversation_id != agent.child_conversation_id
            {
                return Err(RuntimeClientError::ReadCutExpired);
            }
            page.read_cut.activation_id = Some(agent.activation_id);
            Ok(RuntimeClientResult::DomainPage { page })
        })
        .await
        .map_err(|_| RuntimeClientError::ObservationUnavailable {
            message: "total child Trace inspection deadline exhausted".into(),
        })?
    }
}

//! Native wait authority. The task key binds one exact tool occurrence. A
//! questionnaire task references its journal entries, never an audit scan.
use crate::{ConversationStoreError, TranscriptCursor};
use chrono::{DateTime, Utc};
use rustx_types::{
    events::{interaction::InteractionSettlement, types::RuntimeEventEnvelope},
    message::types::ToolCallOccurrenceRef,
    runtime::identity::{AgentId, AttemptId, SubagentId},
    tools::types::{ToolExecutionResult, ToolInvocationId},
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct WaitOwner {
    pub attempt: AttemptId,
    pub invocation: ToolInvocationId,
    pub direct: Option<ToolCallOccurrenceRef>,
}

pub type AuditReceipt = (RuntimeEventEnvelope, TranscriptCursor);

pub struct QuestionnaireReceipt {
    pub requested: AuditReceipt,
    pub settlement: Option<InteractionSettlement>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservationClaims {
    pub message: u64,
    pub human_input: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Observation {
    Job {
        id: rustx_types::runtime::identity::JobId,
    },
    Agent {
        target: Option<AgentId>,
        activations: Vec<SubagentId>,
        start: ObservationClaims,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObservationWait {
    pub subject: Observation,
    pub timeout_seconds: rustx_types::Seconds,
    pub deadline: DateTime<Utc>,
    pub result: Option<Box<ToolExecutionResult>>,
}

#[derive(Debug, Clone, Copy)]
pub enum ObservationClaim {
    Message(u64),
    HumanInput(u64),
}

pub trait NativeWaitStore {
    fn published_job(
        &self,
        job: rustx_types::runtime::identity::JobId,
        agent: &rustx_types::runtime::identity::AgentId,
    ) -> Result<Option<rustx_types::tools::background::JobOutput>, ConversationStoreError>;
    fn has_native_wait(&self, owner: &WaitOwner) -> Result<bool, ConversationStoreError>;
    fn questionnaire(
        &self,
        owner: &WaitOwner,
    ) -> Result<Option<QuestionnaireReceipt>, ConversationStoreError>;
    fn commit_questionnaire(
        &self,
        owner: &WaitOwner,
        event: RuntimeEventEnvelope,
    ) -> Result<AuditReceipt, ConversationStoreError>;
    fn observation_wait(
        &self,
        owner: &WaitOwner,
    ) -> Result<Option<ObservationWait>, ConversationStoreError>;
    fn register_observation(
        &self,
        owner: &WaitOwner,
        subject: Observation,
        timeout: std::time::Duration,
    ) -> Result<ObservationWait, ConversationStoreError>;
    fn observation_claims(&self) -> Result<ObservationClaims, ConversationStoreError>;
    /// False means another wait already claimed this wake. The caller keeps
    /// observing, without modifying or adopting the queued message.
    fn settle_observation(
        &self,
        owner: &WaitOwner,
        result: &ToolExecutionResult,
        claim: Option<ObservationClaim>,
    ) -> Result<bool, ConversationStoreError>;
}

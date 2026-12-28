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
    Delegation {
        activation: SubagentId,
        delivery: DeliveryState,
    },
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

#[derive(Debug, Clone)]
pub enum ObservationClaim {
    Job,
    Agent(SubagentId),
    Message(u64),
    HumanInput(u64),
}

#[derive(Debug, PartialEq, Eq)]
pub enum PendingAgentReport {
    Inline(String),
    Archived { runtime_archive: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeliveryState {
    Dispatched,
    Waiting,
    Collected,
    UserInput,
    Expired,
}

pub struct AgentAnswer {
    pub text: String,
    pub report: Option<rustx_types::runtime::subagent::ChildReport>,
    pub archive: Option<String>,
}

pub trait NativeWaitStore {
    fn agent_answer(
        &self,
        activation: &SubagentId,
    ) -> Result<Option<AgentAnswer>, ConversationStoreError>;
    fn detach_delegation(
        &self,
        owner: &WaitOwner,
        reason: DeliveryState,
    ) -> Result<(), ConversationStoreError>;
    fn pending_agent_report(
        &self,
        activation: &SubagentId,
    ) -> Result<Option<PendingAgentReport>, ConversationStoreError>;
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
    /// Keep observing on `None`. Another wait or request already consumed the input.
    fn settle_observation(
        &self,
        owner: &WaitOwner,
        result: &ToolExecutionResult,
        claim: Option<ObservationClaim>,
    ) -> Result<Option<crate::PendingMutationOutcome>, ConversationStoreError>;
}

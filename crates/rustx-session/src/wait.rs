//! Native wait authority. The task key binds one exact tool occurrence. A
//! questionnaire task references its journal entries, never an audit scan.
use chrono::{DateTime, Utc};
use rustx_events::interaction::InteractionSettlement;
use rustx_events::types::RuntimeEventEnvelope;
use rustx_identity::{AgentId, AttemptId, SubagentId};
use rustx_transcript::durable::canonical::TranscriptCursor;
use rustx_transcript::message::types::ToolCallOccurrenceRef;
use rustx_transcript::tools::types::{ToolExecutionResult, ToolInvocationId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct WaitOwner {
    pub attempt: AttemptId,
    pub invocation: ToolInvocationId,
    pub direct: Option<ToolCallOccurrenceRef>,
}

impl WaitOwner {
    #[must_use]
    pub fn direct(
        attempt: &AttemptId,
        call: &rustx_identity::ToolCallId,
        owner: ToolCallOccurrenceRef,
    ) -> Self {
        Self {
            attempt: attempt.clone(),
            invocation: ToolInvocationId::Agent {
                call_id: call.clone(),
            },
            direct: Some(owner),
        }
    }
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
        id: rustx_identity::JobId,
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
    pub timeout_seconds: rustx_execution_protocol::Seconds,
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
    pub report: Option<rustx_events::runtime::subagent::ChildReport>,
    pub archive: Option<String>,
}

/// Inputs checked before a tool may rejoin an unanswered approval.
/// No decision or execution authority is stored here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalIntent {
    pub permission: rustx_declarations::runtime::permission::resource::ResourcePermissionValue,
    pub tool: crate::work::ToolIntent,
    pub target: Option<(
        std::path::PathBuf,
        Option<rustx_execution_protocol::FileStamp>,
    )>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalWait {
    pub reason: String,
    pub id: rustx_identity::InteractionId,
    pub intent: ApprovalIntent,
    pub digest: String,
}

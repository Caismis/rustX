//! `ProductRoot` schedule definitions and native target admission contracts.
use crate::workflow::scheduled::PinnedScheduledWorkflow;
use chrono::{DateTime, Utc};
use rustx_types::runtime::identity::{ConversationId, MessageId, SessionId};
use rustx_types::runtime::workflow::WorkflowId;
use serde::{Deserialize, Serialize};
use serde_json::Value;
pub(crate) mod content;
pub use content::ScheduleContentRef;
mod store;
pub use store::{SchedulerStore, SchedulerStoreError};

/// Opaque within the authenticated `ProductRoot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct ScheduleId(pub String);

/// Exact target of a native delivery, independent of its definition owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleBinding {
    pub session_id: rustx_types::runtime::identity::SessionId,
    pub node_id: rustx_types::runtime::identity::SessionNodeId,
    pub conversation_id: ConversationId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionTarget {
    ThisSession,
    NewOnce,
    New,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ScheduleTarget {
    Session { session_id: SessionId },
    NewOnce { session_id: SessionId },
    New,
}
impl ScheduleTarget {
    #[must_use]
    pub fn session_id(&self) -> Option<&SessionId> {
        match self {
            Self::Session { session_id } | Self::NewOnce { session_id } => Some(session_id),
            Self::New => None,
        }
    }
}

/// Captured native Session authoring inputs. This never holds a tool approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleContext {
    pub binding: ScheduleBinding,
    pub settings: Value,
    pub workspace_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SchedulePayload {
    Prompt {
        prompt: String,
    },
    Workflow {
        pinned: Box<PinnedScheduledWorkflow>,
        arguments: Value,
    },
}

// Absent means unchanged/default. An explicit JSON null is a real Workflow argument.
fn present<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(de).map(Some)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleCreate {
    pub title: String,
    pub rrule: String,
    pub target: SessionTarget,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<WorkflowId>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub workflow_arguments: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleAction {
    Update,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleEdit {
    pub id: ScheduleId,
    #[schemars(range(min = 1))]
    pub revision: u64,
    pub action: ScheduleAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rrule: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<SessionTarget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<WorkflowId>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub workflow_arguments: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScheduleMutation {
    Create(ScheduleCreate),
    Edit(ScheduleEdit),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleCommand {
    pub command_id: String,
    pub mutation: ScheduleMutation,
}

/// The runtime verifies live root scope and Human provenance before constructing this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleCommandAuthority {
    RuntimeControl,
    HumanRequest {
        message_id: MessageId,
        original_attempt_id: rustx_types::runtime::identity::AttemptId,
    },
}

/// Preparation runs outside both storage transactions. Commit checks the revision again.
#[derive(Debug)]
pub enum SchedulePreparation {
    Return(ScheduleCommandResult),
    Resolve {
        id: WorkflowId,
        arguments: Value,
    },
    Revalidate {
        pinned: Box<PinnedScheduledWorkflow>,
        arguments: Value,
    },
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleStatus {
    Active,
    Paused,
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LastDelivery {
    pub occurrence_id: String,
    pub scheduled_at: DateTime<Utc>,
    pub delivered_at: DateTime<Utc>,
    pub target_session_id: SessionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ScheduleFailure {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleKind {
    Rrule,
}

/// Public value. Execution settings, claims and pin internals stay in native storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleValue {
    pub id: ScheduleId,
    pub revision: u64,
    pub title: String,
    pub kind: ScheduleKind,
    pub rrule: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_ref: Option<ScheduleContentRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<WorkflowId>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub workflow_arguments: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned_workflow_version: Option<String>,
    pub target: ScheduleTarget,
    pub status: ScheduleStatus,
    #[serde(rename = "scheduledAt")]
    pub scheduled_at: Option<DateTime<Utc>>,
    #[serde(rename = "scheduledAtLocal")]
    pub scheduled_at_local: Option<String>,
    pub timezone: String,
    #[serde(rename = "updatedAt")]
    pub updated_at: DateTime<Utc>,
    #[serde(rename = "lastDelivery", skip_serializing_if = "Option::is_none")]
    pub last_delivery: Option<LastDelivery>,
    #[serde(rename = "lastError", skip_serializing_if = "Option::is_none")]
    pub last_error: Option<ScheduleFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ScheduleList {
    pub items: Vec<ScheduleValue>,
    pub shown: usize,
    pub total: u64,
    pub limit: u32,
    pub offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScheduleCommandResult {
    Applied { receipt: Box<ScheduleValue> },
    Deleted { id: ScheduleId },
    Conflict { current: Box<ScheduleValue> },
    NotFound,
    Invalid { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleTriggerId {
    pub schedule_id: ScheduleId,
    pub admission_revision: u64,
    pub occurrence_utc: DateTime<Utc>,
}
impl ScheduleTriggerId {
    #[must_use]
    pub fn correlation(&self) -> String {
        format!(
            "scheduler:{}:{}:{}",
            self.schedule_id.0,
            self.admission_revision,
            self.occurrence_utc.to_rfc3339()
        )
    }
    #[must_use]
    pub fn message_id(&self) -> MessageId {
        MessageId::new(self.correlation())
    }
}

/// Immutable across edits, deletion, lost admission receipts and process restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleClaim<P = SchedulePayload> {
    pub trigger: ScheduleTriggerId,
    pub target_session_id: SessionId,
    pub target: ScheduleTarget,
    pub context: ScheduleContext,
    pub payload: P,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmissionReceipt {
    pub binding: ScheduleBinding,
    pub trigger: ScheduleTriggerId,
    pub accepted_at: DateTime<Utc>,
    pub target: ScheduledTargetReceipt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScheduledTargetReceipt {
    ConversationInbound {
        message_id: MessageId,
        sequence: crate::inbound::InboundSequence,
    },
    Workflow {
        start_id: rustx_types::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId,
        run_id: rustx_types::runtime::workflow::WorkflowRunId,
    },
}

#[derive(Debug, Clone)]
pub enum ScheduleAdmission {
    WorkflowAdmitted {
        receipt: AdmissionReceipt,
        start: Box<crate::workflow::scheduled::lifecycle::ScheduledWorkflowHead>,
    },
    Admitted {
        receipt: AdmissionReceipt,
        inbound: Box<crate::AcceptedInbound>,
    },
    Confirmed {
        receipt: AdmissionReceipt,
    },
    SchedulerCapacity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryState {
    Ready,
    Running,
    Finished,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DispatchFailure {
    Retry(String),
    Permanent(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleSummary {
    pub generation: u64,
    pub pending: Vec<ScheduleTriggerId>,
    pub ready: Vec<ScheduleTriggerId>,
}

/// Closed native storage operations. These never lend a store or runtime.
#[derive(Debug, Clone)]
pub enum ScheduleOperation {
    WorkflowRecovery {
        id: rustx_types::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId,
        after: u64,
        limit: u32,
    },
    WorkflowCancel {
        id: rustx_types::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId,
    },
    WorkflowReconcile {
        id: rustx_types::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId,
        after: u64,
        limit: u32,
    },
    WorkflowReconcileOwned {
        id: rustx_types::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId,
        after: u64,
        limit: u32,
        retirement: crate::workflow::scheduled::lifecycle::ScheduledWorkflowOwnerRetirement,
    },

    PrepareWorkflow {
        id: WorkflowId,
        arguments: Value,
    },
    Inspect {
        claim: Box<ScheduleClaim>,
    },
    Recover,
    Admit {
        claim: Box<ScheduleClaim>,
    },
}
#[derive(Debug, Clone)]
pub enum ScheduleOperationResult {
    WorkflowRecovery(Option<crate::workflow::scheduled::lifecycle::ScheduledWorkflowRecovery>),
    Prepared(Box<PinnedScheduledWorkflow>),
    Summary(ScheduleSummary),
    Delivery(Option<(AdmissionReceipt, DeliveryState)>),
    Admission(ScheduleAdmission),
}
impl ScheduleOperation {
    #[allow(clippy::too_many_lines)] // Closed native store operation dispatch.
    pub fn execute(
        &self,
        store: &crate::sqlite::SqliteConversationStore,
        binding: &ScheduleBinding,
        clock: &dyn rustx_types::runtime::types::RuntimeClock,
    ) -> Result<ScheduleOperationResult, crate::ConversationStoreError> {
        Ok(match self {
            Self::WorkflowRecovery { id, after, limit } => {
                let view = store
                    .scheduled_workflow_recovery(id, *after, *limit)?
                    .filter(|view| view.start.binding == *binding);
                ScheduleOperationResult::WorkflowRecovery(view)
            }
            Self::WorkflowCancel { id } => {
                if store
                    .scheduled_workflow_get(id)?
                    .is_some_and(|start| start.head.binding == *binding)
                {
                    store.scheduled_workflow_cancel(id, clock.now())?;
                }
                ScheduleOperationResult::WorkflowRecovery(
                    store
                        .scheduled_workflow_recovery(id, 0, 100)?
                        .filter(|view| view.start.binding == *binding),
                )
            }
            Self::WorkflowReconcile { id, after, limit } => {
                // This entrance is used only by manager-owned StorageOnly.
                // A live runtime substitutes its exact native owner proof.
                let retirement =
                    crate::workflow::scheduled::lifecycle::ScheduledWorkflowOwnerRetirement {
                        start_id: id.clone(),
                        recovered_writer: true,
                        agent_domain_quiescent: false,
                        interactions_closed: true,
                    };
                return Self::WorkflowReconcileOwned {
                    id: id.clone(),
                    after: *after,
                    limit: *limit,
                    retirement,
                }
                .execute(store, binding, clock);
            }
            Self::WorkflowReconcileOwned {
                id,
                after,
                limit,
                retirement,
            } => {
                use crate::workflow::scheduled::lifecycle::{
                    QuiescenceSource, ScheduledWorkflowOutcome, ScheduledWorkflowQuiescence,
                    ScheduledWorkflowSettlement, ScheduledWorkflowState,
                };
                if let Some(start) = store
                    .scheduled_workflow_get(id)?
                    .filter(|start| start.head.binding == *binding)
                    && matches!(start.head.state, ScheduledWorkflowState::Claimed { .. })
                {
                    store.scheduled_workflow_recover_effects(id, *after, *limit, retirement)?;
                    let source = if matches!(
                        start.head.state,
                        ScheduledWorkflowState::Claimed {
                            effects_started: false,
                            ..
                        }
                    ) {
                        QuiescenceSource::RecoveredNoEffects
                    } else {
                        QuiescenceSource::RecoveredOwners
                    };
                    if store.scheduled_workflow_settle(id,ScheduledWorkflowOutcome::OutcomeUnknown{reason:"native ownership retired after interruption; graph was not replayed".into()},ScheduledWorkflowQuiescence{source},None,clock.now())?==ScheduledWorkflowSettlement::AwaitingNativeProof {
                        store.scheduled_workflow_blocked(id,"recovery_blocked: exact native owner proof is missing; inspect effect owners and use only their supported cancellation/recovery controls")?;
                    }
                }
                ScheduleOperationResult::WorkflowRecovery(
                    store
                        .scheduled_workflow_recovery(id, *after, *limit)?
                        .filter(|view| view.start.binding == *binding),
                )
            }

            Self::PrepareWorkflow { .. } => {
                return Err(crate::ConversationStoreError::InvalidReference(
                    "Workflow preparation requires an active runtime".into(),
                ));
            }
            Self::Inspect { claim } => {
                ScheduleOperationResult::Delivery(store.scheduled_delivery(binding, claim)?)
            }
            Self::Recover => ScheduleOperationResult::Summary(store.schedule_summary()?),
            Self::Admit { claim } => ScheduleOperationResult::Admission(
                store.admit_scheduled_target(binding, claim, clock)?,
            ),
        })
    }
}

/// Process-local dispatch health. Durable records remain scheduling authority.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScheduleDriverDiagnostics {
    pub passes_completed: u64,
    pub stores_visited: u64,
    pub last_pass_ms: u64,
    pub read_timeouts: u64,
    pub dispatch_failures: u64,
    pub inventory_error: Option<String>,
}

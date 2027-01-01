//! Changes that can be committed by one running attempt without also
//! installing a request, a message or a tool result.
use super::Session;
use crate::StoreError as Error;
use chrono::Utc;
use rustx_events::context::operation::CompactionMode;
use rustx_events::types::{
    ModelRetryRecovery, RuntimeEvent as Event, RuntimeEventEnvelope as Entry,
};
use rustx_identity::{AttemptId, EventId, RequestId, ToolCallId, ToolId, TurnId};
use rustx_model::snapshot::ModelRequestOwner;
use rustx_transcript::tools::{invocation::NativeInvocationFact, types::ToolInvocationId};

pub enum TurnStep {
    Start,
    Retry {
        failed_request_id: RequestId,
        retry_number: u32,
        retry_delay_ms: Option<u64>,
        recovery: ModelRetryRecovery,
        retry_index: u32,
        retry_max: u32,
    },
    StartTool {
        tool_call_id: ToolCallId,
        tool_id: ToolId,
    },
    Invocation {
        invocation_id: ToolInvocationId,
        tool_id: ToolId,
        fact: NativeInvocationFact,
    },
}

impl Session {
    pub fn advance_turn(
        &self,
        attempt: &AttemptId,
        turn: u32,
        change: TurnStep,
    ) -> Result<Entry, Error> {
        let event = match change {
            TurnStep::Start => Event::TurnStarted,
            TurnStep::Retry {
                failed_request_id,
                retry_number,
                retry_delay_ms,
                recovery,
                retry_index,
                retry_max,
            } => Event::ModelRetryScheduled {
                failed_request_id,
                retry_number,
                retry_delay_ms,
                recovery,
                retry_index,
                retry_max,
            },
            TurnStep::StartTool {
                tool_call_id,
                tool_id,
            } => Event::ToolExecutionStarted {
                tool_call_id,
                tool_id,
            },
            TurnStep::Invocation {
                invocation_id,
                tool_id,
                fact,
            } => Event::NativeToolInvocation {
                invocation_id,
                tool_id,
                fact,
            },
        };
        self.commit_fact(
            Entry {
                conversation_id: self.conversation_id.clone(),
                attempt_id: Some(attempt.clone()),
                turn_id: Some(TurnId::new(turn.to_string())),
                event_id: EventId::new(""),
                sequence: 0,
                timestamp: Utc::now(),
                event,
                tool_occurrence: None,
                observation: None,
            },
            None,
        )
    }

    pub fn commit_attempt_boundary(&self, entry: Entry) -> Result<Entry, Error> {
        if entry.turn_id.is_some()
            || entry.attempt_id.is_none()
            || !matches!(
                entry.event,
                Event::AttemptStarted { .. }
                    | Event::AttemptFailed { .. }
                    | Event::AttemptCompleted { .. }
                    | Event::AttemptTimedOut { .. }
                    | Event::AttemptLimitExceeded { .. }
                    | Event::AttemptCancelled { .. }
            )
        {
            return Err(Error::InvalidReference(
                "expected an attempt boundary".into(),
            ));
        }
        self.commit_fact(entry, None)
    }

    pub fn settle_request(&self, entry: Entry) -> Result<Entry, Error> {
        if !matches!(
            entry.event,
            Event::ModelRequestCompleted {
                owner: ModelRequestOwner::Agent { .. },
                ..
            } | Event::ModelRequestFailed {
                owner: ModelRequestOwner::Agent { .. },
                ..
            }
        ) {
            return Err(Error::InvalidReference(
                "expected an agent request outcome".into(),
            ));
        }
        self.commit_fact(entry, None)
    }

    pub fn advance_compaction(&self, entry: Entry) -> Result<Entry, Error> {
        if !matches!(
            entry.event,
            Event::CompactionStarted {
                mode: CompactionMode::Blocking | CompactionMode::Manual | CompactionMode::Overflow,
                ..
            } | Event::CompactionOperationUpdated { .. }
                | Event::CompactionChunkAccepted { .. }
                | Event::CompactionCancelled { .. }
                | Event::CompactionFailed { .. }
                | Event::CompactionSkipped { .. }
        ) {
            return Err(Error::InvalidReference(
                "expected compaction progress".into(),
            ));
        }
        self.commit_fact(entry, None)
    }

    pub fn record_workflow_progress(&self, entry: Entry) -> Result<Entry, Error> {
        if !matches!(
            entry.event,
            Event::WorkflowBlockStarted { .. }
                | Event::WorkflowBlockSettled { .. }
                | Event::WorkflowLoopIterationAdmitted { .. }
                | Event::WorkflowLoopIterationSettled { .. }
                | Event::WorkflowLoopExited { .. }
                | Event::WorkflowBranchSelected { .. }
                | Event::WorkflowNodeStarted { .. }
                | Event::WorkflowNodeInputRecorded { .. }
                | Event::WorkflowNodeOutputRecorded { .. }
                | Event::WorkflowNodeWaiting { .. }
                | Event::WorkflowNodeSettled { .. }
                | Event::WorkflowAgentAdmitted { .. }
                | Event::WorkflowCompleted { .. }
                | Event::WorkflowFailed { .. }
                | Event::WorkflowCancelled { .. }
                | Event::NativeToolInvocation {
                    invocation_id: ToolInvocationId::Workflow { .. }
                        | ToolInvocationId::Programmatic { .. },
                    ..
                }
        ) {
            return Err(Error::InvalidReference("expected workflow progress".into()));
        }
        self.commit_fact(entry, None)
    }
}

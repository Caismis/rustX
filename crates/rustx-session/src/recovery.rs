//! Fence process-local owners and close abandoned effects. Runnable work
//! stays in the Session and is claimed by the Host after activation.
use std::sync::Arc;

use crate::StoreError;
use rustx_events::types::{
    AttemptFailure, RuntimeEvent, RuntimeEventEnvelope, SubagentOwnershipKind,
    SubagentTerminalState,
};
use rustx_identity::{EventId, MessageId, RequestId, ToolCallId, ToolExecutionId, ToolId};
use rustx_transcript::message::types::{MessageBlock, ToolCallOccurrenceRef, ToolMessageBlock};

use rustx_transcript::runtime::types::{CancellationReason, RuntimeClock, RuntimeError};
use rustx_transcript::tools::types::{
    ToolCancellationPhase, ToolExecutionResult, ToolExecutionStatus,
};

use crate::work::{CallState, CallTask, Step, Task};

fn interrupted_result(
    call: Option<CallTask>,
    tool: &ToolId,
) -> Result<crate::work::PublishedResult, StoreError> {
    if let Some(task) = call {
        if task.tool_id != *tool {
            return Err(StoreError::Storage("call task has a different tool".into()));
        }
        return Ok(match task.state {
            CallState::Completed(known) => known,
            CallState::Started(_) => crate::work::PublishedResult {
                result: Arc::new(unknown_outcome_result(tool)),
                position: None,
            },
        });
    }
    Ok(crate::work::PublishedResult {
        position: None,
        result: Arc::new(ToolExecutionResult {
            status: ToolExecutionStatus::Cancelled {
                reason: CancellationReason::ParentCancelled,
                phase: ToolCancellationPhase::BeforeStart,
            },
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            content: Vec::new(),
            duration_ms: 0,
            exit_code: None,
            artifacts: Vec::new(),
            truncation: None,
            workflow: None,
            managed_output: None,
        }),
    })
}

fn interrupted_message(
    occurrence: &ToolCallOccurrenceRef,
    call: &ToolCallId,
    tool: &ToolId,
    result: Arc<ToolExecutionResult>,
) -> ToolMessageBlock {
    ToolMessageBlock {
        id: MessageId::new(format!(
            "{}-recovered-tool-{call}",
            occurrence.assistant_message_id
        )),
        occurrence: occurrence.clone(),
        tool_call_id: call.clone(),
        tool_id: tool.clone(),
        result,
    }
}

/// Host state needed after releasing abandoned process leases.
#[derive(Debug)]
pub struct Watermarks {
    pub highest_subagent_ordinal: u64,
    pub latest_primary_request: Option<RequestId>,
}

/// Root Hosts claim foreground work through ordinary dispatch. A child
/// activation cannot resume its former parent's delegated attempt.
pub fn attach(
    store: &crate::Session,
    clock: &dyn RuntimeClock,
    supervised: &[ToolExecutionId],
    is_root: bool,
) -> Result<Watermarks, StoreError> {
    let work = store.leases(!is_root)?;
    for start in store.load_unsettled_publication_streams()? {
        store.abort_publication(&start, clock.now())?;
    }
    if work.has_imports {
        settle_orphans(store, clock)?;
    }
    if let Some(task) = work.task {
        task.close(store, clock)?;
    }
    for job in work.background {
        if supervised.contains(&job.execution_id) {
            continue;
        }
        let (draft, event) = crate::background_facts::recovery_terminal_publication(
            store.conversation_id(),
            &job.execution_id,
            job.job_id,
            &job.tool_name,
            job.intent,
            clock.now(),
        );
        store.accept_inbound_with_event(draft, event, None)?;
    }
    for child in work.subagents {
        let timestamp = clock.now();
        match child.ownership {
            SubagentOwnershipKind::Normal => {
                let (draft, event) = crate::subagent_facts::recovery_terminal_publication(
                    store.conversation_id(),
                    &child.subagent_id,
                    &child.child_agent_id,
                    &child.agent,
                    &child.definition_digest,
                    timestamp,
                );
                store.accept_subagent_terminal(draft, event)?;
            }
            SubagentOwnershipKind::Workflow => {
                let event = crate::subagent_facts::terminal_settlement(
                    store.conversation_id(),
                    &child.subagent_id,
                    &child.child_agent_id,
                    SubagentTerminalState::Interrupted,
                    false,
                    timestamp,
                );
                store.commit_subagent_terminal(event)?;
            }
        }
    }
    Ok(Watermarks {
        highest_subagent_ordinal: work.highest_subagent_ordinal,
        latest_primary_request: work.latest_primary_request,
    })
}

fn settle_orphans(store: &crate::Session, clock: &dyn RuntimeClock) -> Result<(), StoreError> {
    let open = store.orphan_calls()?;
    // Seeded calls without an attempt cannot own execution records.
    let mut tasks = if open.iter().any(|call| call.attempt.is_some()) {
        store.call_tasks()?
    } else {
        crate::work::Calls::new()
    };
    for group in open.chunk_by(|a, b| a.assistant == b.assistant) {
        let mut blocks = Vec::with_capacity(group.len());
        let mut events = Vec::with_capacity(group.len());
        for call in group {
            let task = call
                .attempt
                .as_ref()
                .and_then(|id| tasks.remove(&(id.clone(), call.id.clone())));
            let result = interrupted_result(task, &call.tool)?;
            let message =
                interrupted_message(&call.occurrence, &call.id, &call.tool, result.result);
            events.push(RuntimeEventEnvelope {
                tool_occurrence: None,
                observation: None,
                event_id: EventId::new(format!("recovery-tool-committed:{}", message.id)),
                sequence: 0,
                conversation_id: store.conversation_id().clone(),
                attempt_id: None,
                turn_id: None,
                timestamp: clock.now(),
                event: RuntimeEvent::ToolMessageCommitted {
                    message_id: message.id.clone(),
                    tool_call_id: call.id.clone(),
                },
            });
            blocks.push(MessageBlock::Tool(message));
        }
        let hooks = group[0].attempt.clone().map_or(
            crate::hooks::ToolBatchHooks::None,
            crate::hooks::ToolBatchHooks::Repair,
        );
        store.append_tool_messages(&blocks, &events, hooks)?;
    }
    crate::process_death::reach("after:repair_tool_turns");
    Ok(())
}

impl Task {
    pub fn close(
        &self,
        store: &crate::Session,
        clock: &dyn RuntimeClock,
    ) -> Result<(), StoreError> {
        let Some(attempt_id) = &self.attempt else {
            return Ok(());
        };
        let envelope = RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: EventId::new(format!("recovery-attempt-terminal:{attempt_id}")),
            sequence: 0,
            conversation_id: store.conversation_id().clone(),
            attempt_id: Some(attempt_id.clone()),
            turn_id: None,
            timestamp: clock.now(),
            event: if self.cancelled {
                RuntimeEvent::AttemptCancelled {
                    attempt_id: attempt_id.clone(),
                    reason: CancellationReason::UserRequested,
                }
            } else {
                RuntimeEvent::AttemptFailed {
                    attempt_id: attempt_id.clone(),
                    error: AttemptFailure::Runtime {
                        error: RuntimeError::RestartInterrupted {
                            message: self.interruption().to_owned(),
                        },
                    },
                }
            },
        };
        if let Step::Tools { assistant, .. } = &self.step {
            let (_, mut order) = store.active_tool_batch(attempt_id, assistant)?;
            let mut tasks = store.call_tasks()?;
            let mut outputs = Vec::with_capacity(order.call_count());
            for call in &mut order.calls {
                let task = tasks.remove(&(attempt_id.clone(), call.id.clone()));
                let known = interrupted_result(task, &call.tool)?;
                outputs.push(crate::ToolOutput {
                    message: interrupted_message(
                        &call.occurrence,
                        &call.id,
                        &call.tool,
                        known.result.clone(),
                    ),
                    completion: None,
                });
                call.published = Some(known);
            }
            store.retire_tools(order, outputs, envelope)?;
            crate::process_death::reach("after:repair_tool_turns");
        } else {
            store.commit_attempt_boundary(envelope)?;
        }
        Ok(())
    }

    fn interruption(&self) -> &'static str {
        match self.step {
            Step::Request { .. } => {
                "Connection interrupted by restart. The provider outcome is unknown and the request was not repeated."
            }
            Step::Complete => {
                "The last step completed durably. The attempt was interrupted before settlement, so no response body is fabricated."
            }
            Step::Failed { .. } => "The model request failed durably and was not retried.",
            _ => {
                "The Host stopped and cannot continue this step. Uncertain effects were not repeated."
            }
        }
    }
}

pub fn unknown_outcome_result(tool_id: &ToolId) -> ToolExecutionResult {
    let detail = if tool_id.as_str() == rustx_transcript::tools::types::CODE_MODE_TOOL_ID {
        "The runtime restarted before the script committed. Store changes were discarded. External actions may have completed and were not rolled back."
    } else {
        "execution started, then the runtime restarted before a durable outcome was committed"
    };
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: ToolExecutionStatus::OutcomeUnknown {
            detail: detail.to_owned(),
        },
        content: Vec::new(),
        duration_ms: 0,
        exit_code: None,
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

#[cfg(any(test, feature = "test-hooks"))]
pub mod inspection;

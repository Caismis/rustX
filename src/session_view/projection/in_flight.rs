use super::SharedSnapshot;
use super::{
    ForegroundToolExecution, ForegroundToolState, InFlightBlock, ToolCallId, ViewAttemptFailure,
    ViewOutcome,
};
use std::sync::Arc;

pub(super) const LIVE_PREVIEW_BYTES: usize = 256;

pub(super) fn inline_prefix(value: &str) -> String {
    value[..value.floor_char_boundary(LIVE_PREVIEW_BYTES)].to_owned()
}

pub(super) fn bounded_diagnostic(value: &str) -> String {
    let mut end = value.len().min(1024);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}
pub(super) fn bounded_outcome(outcome: &ViewOutcome) -> ViewOutcome {
    use rustx_transcript::runtime::types::RuntimeError as Error;
    match outcome {
        ViewOutcome::Failed {
            error:
                ViewAttemptFailure::Model {
                    kind,
                    message,
                    retry_after_ms,
                },
            error_deferred,
            error_source,
        } => ViewOutcome::Failed {
            error_deferred: *error_deferred,
            error_source: error_source.clone(),
            error: ViewAttemptFailure::Model {
                kind: kind.clone(),
                message: bounded_diagnostic(message),
                retry_after_ms: *retry_after_ms,
            },
        },
        ViewOutcome::Failed {
            error: ViewAttemptFailure::Runtime { error },
            error_deferred,
            error_source,
        } => ViewOutcome::Failed {
            error_deferred: *error_deferred,
            error_source: error_source.clone(),
            error: ViewAttemptFailure::Runtime {
                error: match error {
                    Error::Internal { message } => Error::Internal {
                        message: bounded_diagnostic(message),
                    },
                    Error::InvalidState { message } => Error::InvalidState {
                        message: bounded_diagnostic(message),
                    },
                    Error::Unsupported { message } => Error::Unsupported {
                        message: bounded_diagnostic(message),
                    },
                    Error::MissingWorkflowOutput => Error::MissingWorkflowOutput,
                    Error::MalformedToolCallLimit { batches } => {
                        Error::MalformedToolCallLimit { batches: *batches }
                    }
                    Error::DurableStore { message } => Error::DurableStore {
                        message: bounded_diagnostic(message),
                    },
                    Error::ContractViolation { message } => Error::ContractViolation {
                        message: bounded_diagnostic(message),
                    },
                    Error::ContextPreparationFailed { message } => {
                        Error::ContextPreparationFailed {
                            message: bounded_diagnostic(message),
                        }
                    }
                    Error::ContextCompactionFailed { message } => Error::ContextCompactionFailed {
                        message: bounded_diagnostic(message),
                    },
                    Error::PreStepRejected { reason } => Error::PreStepRejected {
                        reason: bounded_diagnostic(reason),
                    },
                    Error::PreStepPolicyFailed { message } => Error::PreStepPolicyFailed {
                        message: bounded_diagnostic(message),
                    },
                    Error::ToolResultObservationFailed { message } => {
                        Error::ToolResultObservationFailed {
                            message: bounded_diagnostic(message),
                        }
                    }
                    Error::RestartInterrupted { message } => Error::RestartInterrupted {
                        message: bounded_diagnostic(message),
                    },
                    Error::DeferredContextRejected { message } => Error::DeferredContextRejected {
                        message: bounded_diagnostic(message),
                    },
                },
            },
        },
        ViewOutcome::Completed {
            finish_reason: rustx_transcript::model::finish::ModelFinishReason::Other { reason },
            finish_reason_deferred,
            finish_reason_source,
        } => ViewOutcome::Completed {
            finish_reason: rustx_transcript::model::finish::ModelFinishReason::Other {
                reason: bounded_diagnostic(reason),
            },
            finish_reason_deferred: *finish_reason_deferred || reason.len() > 1024,
            finish_reason_source: finish_reason_source.clone(),
        },
        other => other.clone(),
    }
}
pub(super) fn foreground_slot_for_event<'a>(
    slots: &'a mut [ForegroundToolExecution],
    call_id: &ToolCallId,
    occurrence: Option<&rustx_events::types::ToolObservationOccurrence>,
) -> Option<&'a mut ForegroundToolExecution> {
    if let Some(native) = occurrence {
        return slots.iter_mut().find(|slot| {
            slot.occurrence.block_index == native.block_index
                && slot.occurrence.locator
                    == rustx_observation::content::CanonicalContentLocator::ByLedgerPosition {
                        position: native.ledger_position,
                    }
        });
    }
    foreground_slot_mut(slots, call_id)
}
pub(super) fn foreground_slot_mut<'a>(
    foreground: &'a mut [ForegroundToolExecution],
    call_id: &ToolCallId,
) -> Option<&'a mut ForegroundToolExecution> {
    foreground
        .iter_mut()
        .find(|slot| slot.call_id.as_ref() == Some(call_id))
}
pub(super) fn update_stored_tool_slots(
    snapshot: &mut SharedSnapshot,
    occurrence: &crate::observation::tool::ViewToolOccurrence,
    mut update: impl FnMut(&mut crate::observation::tool::ForegroundToolExecution),
) {
    let matching: Vec<_> = snapshot
        .message_descriptors
        .iter()
        .enumerate()
        .filter_map(|(index, descriptor)| {
            descriptor
                .tool_calls
                .iter()
                .any(|slot| &slot.occurrence == occurrence)
                .then_some(index)
        })
        .collect();
    for index in matching {
        for slot in &mut Arc::make_mut(&mut snapshot.message_descriptors[index]).tool_calls {
            if &slot.occurrence == occurrence {
                update(slot);
            }
        }
    }
    if snapshot.transcript.entries.iter().any(|entry| {
        entry
            .tool_calls
            .iter()
            .any(|slot| &slot.occurrence == occurrence)
    }) {
        for slot in snapshot
            .transcript
            .entries
            .iter_mut()
            .flat_map(|entry| &mut Arc::make_mut(entry).tool_calls)
        {
            if &slot.occurrence == occurrence {
                update(slot);
            }
        }
    }
}
pub(super) fn deferred_live_block(block: &InFlightBlock) -> InFlightBlock {
    match block {
        InFlightBlock::Text { block_index, .. } => InFlightBlock::Text {
            block_index: *block_index,
            text: String::new(),
        },
        InFlightBlock::Reasoning { block_index, .. } => InFlightBlock::Reasoning {
            block_index: *block_index,
            text: String::new(),
        },
        InFlightBlock::Refusal { block_index, .. } => InFlightBlock::Refusal {
            block_index: *block_index,
            text: String::new(),
        },
        InFlightBlock::ToolCall {
            block_index,
            call_id,
            metadata_ref,
            tool_id,
            name,
            ..
        } => InFlightBlock::ToolCall {
            block_index: *block_index,
            call_id: call_id.clone(),
            metadata_ref: metadata_ref.clone(),
            tool_id: tool_id.clone(),
            name: name.clone(),
            arguments: String::new(),
        },
    }
}
pub(super) fn arguments_of(state: &ForegroundToolState) -> String {
    match state {
        ForegroundToolState::Assembled { arguments }
        | ForegroundToolState::Running { arguments, .. }
        | ForegroundToolState::Settled { arguments, .. } => arguments.clone(),
    }
}
pub(super) fn inline_block_bytes(block: &InFlightBlock, field: &str) -> u64 {
    let value = match block {
        InFlightBlock::Text { text, .. }
        | InFlightBlock::Reasoning { text, .. }
        | InFlightBlock::Refusal { text, .. } => text,
        InFlightBlock::ToolCall { arguments, .. } if field == "arguments" => arguments,
        InFlightBlock::ToolCall { .. } => return 0,
    };
    value.len() as u64
}

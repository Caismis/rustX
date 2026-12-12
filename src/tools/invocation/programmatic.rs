//! Programmatic child identity, admission, and invocation-local MCP replies.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use rustx_code_mode_protocol::{HostMessage, Reply, RequestId, encode_host};
use serde_json::Value;
use tokio::sync::Semaphore;

use crate::message::types::ToolCallOccurrenceRef;
use crate::runtime::cancellation::{ExecutionCancellation, ExecutionCancellationTrigger};
use crate::runtime::identity::{AttemptId, ToolId};
use crate::runtime::interaction::InteractionExecution;
use crate::tools::deadline::ToolCancellationCause;
use crate::tools::executor::{ToolExecutionContext, ToolRegistration};
use crate::tools::types::{ToolDefinition, ToolInvocationId, ToolOrigin};

use super::NativeInvocationFact;
use super::leaf::{
    InvocationControlFailure, LeafExecutionOptions, LeafInvocationError, LeafInvocationEvent,
    NativeInvocationScope, SettledLeaf, invoke,
};

pub(crate) use rustx_types::tools::invocation::{
    ProgrammaticInvocationResult, ProgrammaticResultContent,
};

use rustx_types::tools::invocation::PROGRAMMATIC_CALL_BUDGET;

const _: () =
    assert!(PROGRAMMATIC_CALL_BUDGET as usize == rustx_code_mode_protocol::MAX_TOOL_CALLS);

pub(crate) fn programmatic_result_fits(
    id: RequestId,
    result: &ProgrammaticInvocationResult,
) -> bool {
    encode_host(&HostMessage::Reply {
        id,
        reply: Reply::Fulfilled { value: result },
    })
    .is_ok()
}

/// One caller-owned program. The input registrations are the frozen programmatic
/// selection. Callers keep all polled leaf futures owned and drain them on stop.
pub(crate) struct ProgrammaticInvocationScope<'a> {
    context: &'a ToolExecutionContext<'a>,
    attempt: &'a AttemptId,
    parent: &'a ToolCallOccurrenceRef,
    sequence: AtomicU32,
    slots: Semaphore,
    stop: ExecutionCancellationTrigger,
    cancellation: ExecutionCancellation,
}

impl<'a> ProgrammaticInvocationScope<'a> {
    /// Derives program authority from a real foreground composite execution.
    pub(crate) fn new(context: &'a ToolExecutionContext<'a>) -> Option<Self> {
        let services = context.native.as_ref()?;
        let InteractionExecution::Attempt { attempt_id, .. } = &services.execution else {
            return None;
        };
        let parent = context.canonical_occurrence?;
        let (stop, cancellation) = context.cancellation.child_execution();
        Some(Self {
            context,
            attempt: attempt_id,
            parent,
            sequence: AtomicU32::new(0),
            slots: Semaphore::new(rustx_code_mode_protocol::MAX_PENDING_TOOL_CALLS),
            stop,
            cancellation,
        })
    }

    pub(crate) fn cancellation(&self) -> &ExecutionCancellation {
        &self.cancellation
    }

    pub(crate) fn stop(&self, cause: ToolCancellationCause) {
        self.stop.cancel(cause);
    }

    /// Invokes the exact frozen registration once. The bridge resolves its
    /// caller's source-local reference before submitting here and supplies a
    /// sink for the native facts, including the parent occurrence in the ID.
    /// The Started sink runs inside the cancellation commit gate and must not
    /// reenter cancellation. A rejected Started fact prevents dispatch.
    pub(crate) async fn invoke_leaf(
        &self,
        selected: &[ToolRegistration],
        tool: &ToolDefinition,
        arguments: &Value,
        reply_id: RequestId,
        emit: impl FnMut(
            &ToolInvocationId,
            &ToolId,
            NativeInvocationFact,
        ) -> Result<(), InvocationControlFailure>,
        on_control_failure: &(dyn Fn(&str) + Send + Sync),
    ) -> Result<ProgrammaticInvocationResult, LeafInvocationError> {
        let scope = NativeInvocationScope::new(
            self.context
                .native
                .as_ref()
                .expect("programmatic native services"),
            selected,
            self.context.environment,
            &self.cancellation,
        );
        let registration = scope.resolve(tool)?;
        if !matches!(
            tool.origin,
            ToolOrigin::Mcp { .. } | ToolOrigin::ManagedPython { .. }
        ) {
            return Err(LeafInvocationError::Unavailable(
                "programmatic tools must be MCP leaves".into(),
            ));
        }
        let _slot = tokio::select! {
            biased;
            () = self.cancellation.cancelled() => return Err(closed()),
            permit = self.slots.acquire() => permit.expect("scope owns its capacity"),
        };
        let sequence = self
            .cancellation
            .with_active(|| {
                self.sequence
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                        (current < PROGRAMMATIC_CALL_BUDGET).then_some(current + 1)
                    })
            })
            .ok_or_else(closed)?
            .map_err(|_| {
                LeafInvocationError::Rejected("programmatic call budget exhausted".into())
            })?;
        let id = ToolInvocationId::Programmatic {
            attempt_id: self.attempt.clone(),
            parent: self.parent.clone(),
            child_sequence: sequence + 1,
        };
        let stop = || {
            self.stop(ToolCancellationCause::Attempt(
                crate::runtime::types::CancellationReason::ParentCancelled,
            ));
        };
        let control_failed = |reason: &str| {
            stop();
            on_control_failure(reason);
        };
        let output = ProgrammaticOutput::new(reply_id);
        let mut emit = emit;
        let settled = invoke(
            &scope,
            id.clone(),
            registration,
            arguments,
            LeafExecutionOptions {
                programmatic_output: Some(&output),
                on_control_failure: Some(&control_failed),
                on_outcome_unknown: Some(&stop),
                ..Default::default()
            },
            |event| match event {
                LeafInvocationEvent::Fact(fact) => emit(&id, &tool.id, fact),
                LeafInvocationEvent::Authorizing => Ok(()),
            },
        )
        .await;
        if matches!(settled, Err(LeafInvocationError::Control(_))) {
            stop();
        }
        Ok(output.finish(settled?))
    }
}

#[cfg(test)]
mod tests;

fn closed() -> LeafInvocationError {
    LeafInvocationError::Rejected("programmatic invocation admission is closed".into())
}

/// Rust-only return channel. Neither the model result nor a Journal fact owns it.
pub(crate) struct ProgrammaticOutput {
    reply_id: RequestId,
    value: OnceLock<(Option<bool>, ProgrammaticResultContent)>,
    terminality_failure: OnceLock<String>,
}

impl ProgrammaticOutput {
    pub(crate) fn new(reply_id: RequestId) -> Self {
        Self {
            reply_id,
            value: OnceLock::new(),
            terminality_failure: OnceLock::new(),
        }
    }

    pub(crate) fn reply_id(&self) -> RequestId {
        self.reply_id
    }

    pub(crate) fn report_terminality_failure(&self, reason: &str) {
        let _ = self.terminality_failure.set(reason.to_owned());
    }

    pub(crate) fn terminality_failure(&self) -> Option<&String> {
        self.terminality_failure.get()
    }

    pub(crate) fn publish(&self, is_error: Option<bool>, output: ProgrammaticResultContent) {
        let _ = self.value.set((is_error, output));
    }

    fn finish(self, settled: SettledLeaf) -> ProgrammaticInvocationResult {
        let (is_error, output) = self
            .value
            .into_inner()
            .unwrap_or((None, ProgrammaticResultContent::Unavailable));
        let mut result = ProgrammaticInvocationResult {
            status: settled.result.status,
            settlement: settled.settlement,
            is_error,
            managed_output: settled.result.managed_output.filter(|output| {
                matches!(
                    **output,
                    crate::tools::types::ManagedOutputContinuation::Complete { .. }
                )
            }),
            output,
        };
        if matches!(result.output, ProgrammaticResultContent::Complete { .. })
            && !programmatic_result_fits(self.reply_id, &result)
        {
            // MCP preflights the exact reply before dropping its original. A
            // changed settlement envelope must never claim complete delivery.
            result.status = crate::tools::types::ToolExecutionStatus::Failed {
                error: "settled programmatic reply exceeds the bridge frame limit".into(),
            };
            result.output = ProgrammaticResultContent::Unavailable;
        }
        result
    }
}

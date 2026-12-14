//! Programmatic child identity, admission, and invocation-local script replies.

use std::sync::OnceLock;

use serde_json::Value;

use crate::message::types::ToolCallOccurrenceRef;
use crate::runtime::cancellation::{ExecutionCancellation, ExecutionCancellationTrigger};
use crate::runtime::identity::{AttemptId, ToolId};
use crate::runtime::interaction::InteractionExecution;
use crate::tools::deadline::ToolCancellationCause;
use crate::tools::executor::{ToolExecutionContext, ToolRegistration};
use crate::tools::types::{ToolDefinition, ToolInvocationId};

use super::NativeInvocationFact;
use super::leaf::{
    InvocationControlFailure, LeafExecutionOptions, LeafInvocationError, LeafInvocationEvent,
    NativeInvocationScope, SettledLeaf, invoke,
};

pub(crate) use rustx_types::tools::invocation::{
    ProgrammaticInvocationResult, ProgrammaticResultContent,
};

/// One caller-owned program. The input registrations are the frozen programmatic
/// selection. Callers keep all polled leaf futures owned and drain them on stop.
pub(crate) struct ProgrammaticInvocationScope<'a> {
    context: &'a ToolExecutionContext<'a>,
    review: super::Review,
    attempt: &'a AttemptId,
    parent: &'a ToolCallOccurrenceRef,
    deliveries: std::sync::Mutex<
        std::collections::BTreeMap<u32, Vec<crate::tools::session_files::SessionFileReference>>,
    >,
    stop: ExecutionCancellationTrigger,
    cancellation: ExecutionCancellation,
}

impl<'a> ProgrammaticInvocationScope<'a> {
    /// Derives program authority from a real foreground composite execution.
    pub(crate) fn new(
        context: &'a ToolExecutionContext<'a>,
        review: super::Review,
    ) -> Option<Self> {
        let services = context.native.as_ref()?;
        let InteractionExecution::Attempt { attempt_id, .. } = &services.execution else {
            return None;
        };
        let parent = context.canonical_occurrence?;
        let (stop, cancellation) = context.cancellation.child_execution();
        Some(Self {
            context,
            review,
            attempt: attempt_id,
            parent,
            deliveries: std::sync::Mutex::default(),
            stop,
            cancellation,
        })
    }

    pub(crate) fn restore_effects(
        &self,
        sequence: u32,
        todos: Vec<crate::tools::todo::TodoEffect>,
        deliveries: Vec<crate::tools::session_files::SessionFileReference>,
    ) -> Result<(), String> {
        for effect in todos {
            let writer = self
                .context
                .todos()
                .ok_or("Todo authority is unavailable")?;
            let id = ToolInvocationId::Programmatic {
                attempt_id: self.attempt.clone(),
                parent: self.parent.clone(),
                child_sequence: sequence,
            };
            let accepted = writer
                .replace(&id, effect.snapshot.todos.clone())
                .map_err(|e| e.to_string())?;
            if accepted != effect {
                return Err("Recovered Todo effect belongs to another child".into());
            }
        }
        if !deliveries.is_empty() {
            self.deliveries
                .lock()
                .expect("program deliveries")
                .insert(sequence, deliveries);
        }
        Ok(())
    }

    pub(crate) fn take_deliveries(&self) -> Vec<crate::tools::session_files::SessionFileReference> {
        std::mem::take(&mut *self.deliveries.lock().expect("program deliveries"))
            .into_values()
            .flatten()
            .collect()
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
        sequence: u32,
        selected: &[ToolRegistration],
        tool: &ToolDefinition,
        arguments: &Value,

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
        if self.cancellation.is_cancelled() {
            return Err(closed());
        }
        let id = ToolInvocationId::Programmatic {
            attempt_id: self.attempt.clone(),
            parent: self.parent.clone(),
            child_sequence: sequence,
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
        let output = ProgrammaticOutput::new();
        let mut emit = emit;
        let settled = invoke(
            &scope,
            id.clone(),
            registration,
            arguments,
            LeafExecutionOptions {
                parent: Some((self.context, self.review)),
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
        let mut settled = settled?;
        if !settled.result.deliveries.is_empty() {
            self.deliveries
                .lock()
                .expect("program deliveries")
                .insert(sequence, std::mem::take(&mut settled.result.deliveries));
        }
        Ok(output.finish(settled))
    }
}

#[cfg(test)]
mod tests;

fn closed() -> LeafInvocationError {
    LeafInvocationError::Rejected("programmatic invocation admission is closed".into())
}

/// Rust-only return channel. Neither the model result nor a Journal fact owns it.
pub(crate) struct ProgrammaticOutput {
    value: OnceLock<(Option<bool>, ProgrammaticResultContent)>,
    terminality_failure: OnceLock<String>,
}

impl ProgrammaticOutput {
    pub(crate) fn new() -> Self {
        Self {
            value: OnceLock::new(),
            terminality_failure: OnceLock::new(),
        }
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
        let (is_error, output) = self.value.into_inner().unwrap_or_else(|| {
            let output =
                if settled.result.status == crate::tools::types::ToolExecutionStatus::Success {
                    ProgrammaticResultContent::Complete {
                        structured_content: None,
                        content: settled.result.content,
                    }
                } else {
                    ProgrammaticResultContent::Unavailable
                };
            (None, output)
        });
        ProgrammaticInvocationResult {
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
        }
    }
}

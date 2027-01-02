//! Each [attempt](AgentExecution) owns its model turns, tool calls and terminal outcome.
//! The Host drives each turn. Cancellation propagates to each model invocation.
//! [`AttemptLifecycle`] supplies policies for steps, tools and completed results.

#[cfg(test)]
mod capture;
pub mod execution;
pub mod lifecycle;

pub use crate::runtime::inbound::InitialTurnTrigger;

#[cfg(test)]
pub(crate) use capture::ExecutionCapture;
pub use execution::{
    AgentExecution, AgentExecutionRequest, AgentExecutionResult, DurableFailureKind,
};
pub use lifecycle::{
    AlwaysEnter, AttemptLifecycle, LifecycleError, NoDeferredContext, ObservedToolInvocation,
    PreStepBatch, PreStepDecision, PreStepPolicy, PreToolDecision, PreToolPolicy, PreToolView,
    RegisteredToolResultObserver, ToolResultObservation, ToolResultObserver,
};
pub use rustx_session::observation::status::AgentStatusObservation;

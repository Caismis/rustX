//! Runtime-owned identities, shared semantics, coordination contracts, and
//! provider boundaries.
//!
//! This module owns Layer-0 types that are shared across message, tool,
//! model, event, and manifest contracts: strongly typed identifiers,
//! cancellation reasons, runtime errors, and the provider continuation-state
//! boundary. It also owns the narrow conversation inbound mailbox
//! ([`ConversationInboundMailbox`]): a per-conversation in-memory
//! coordination contract that both the agent kernel and future runtime
//! producers can depend on without the tool plane depending upward on
//! `src/agent`. The mailbox is coordination only — it is not canonical
//! history, not the Event Journal, not a scheduler, supervisor, or
//! persistent service layer. M9c composes the concrete conversation-owned
//! drain/quiescence boundaries; it is not a generic scheduler or plugin
//! lifecycle system. M5 implements only the narrow internal
//! process-supervision capability required for Bash catastrophic
//! supervisor-loss recovery (`rustx_process_supervisor::process_supervision`): Linux
//! uses one-time child-subreaper activation; macOS uses its direct
//! process-group path without an equivalent orphan-adoption primitive. That
//! is coordination infrastructure, not a generic process manager and not a
//! public runtime API.

pub mod agent_profile;
pub mod auxiliary;
pub mod capability_inspection;
/// Native configuration-adoption contracts: prepared candidates, adoption
/// eligibility/refusal, admitted Attempt configuration, and cache impact.
pub mod configuration_commit;
pub mod driver;
pub use rustx_identity as identity;
pub mod inbound;
pub(crate) mod interaction;
/// Fixed execution-permission modes, resource overrides, and the built-in
/// permission matrix (Issue #544).
pub mod permission;
pub(crate) mod wait;

pub(crate) mod observation;
pub(crate) use rustx_session::process_death;
pub mod hooks;
pub(crate) mod process_output;
/// SQLite-free domain contracts and backend boundary for conversation recall.
pub mod recall;
pub(crate) mod recall_cursor;
/// The runtime-owned provider-neutral request read handle (M8 / Issue #11):
/// immutable request snapshots are persisted at request start and resolved on
/// demand from the native durable conversation authority. Not client
/// projection state.
pub mod request_history;
/// Immutable process-local resource generations and their explicit loader.
pub mod resources;
/// Native async one-shot subagents (Issue #60): conversation-owned child
/// rustX runtimes reusing the real runtime stack headlessly. The logical
/// owner is [`subagent::SubagentRegistry`]; the sole low-level process
/// owner is the driver task; the message bus is always the destination
/// conversation's ordinary durable inbound path.
pub mod subagent;
/// Native bounded Workflow definitions, immutable compiled programs, and
/// catalog admission (Issue #83).
pub mod workflow;

pub use driver::{
    ApprovalModeUpdateError, CancelAttemptError, ConversationContextConfig, InboundAdmission,
    InboundAdmissionError, ModelUpdateError, SessionConfig, SessionDriver, SessionDriverError,
};
pub use identity::{
    AgentId, AgentVersionId, ArtifactId, AttemptId, CapabilityRevision, ConversationId, EventId,
    InteractionId, McpServerId, MessageId, RequestId, RuntimeResourceRevision, SkillId,
    SkillVersionId, ToolCallId, ToolExecutionId, ToolId, TurnId,
};
pub use inbound::{ConversationInboundMailbox, InboundItem, InboundSequence, MailboxError};
pub use request_history::{RequestHistory, RequestHistoryError};
pub use resources::{
    PreparedRuntimeResources, ProjectContextFile, RuntimeResourceLoadError,
    RuntimeResourceSnapshot, load_project_context_files,
};
pub use workflow::{
    WorkflowAgentProgram, WorkflowBlock, WorkflowCatalog, WorkflowCatalogError,
    WorkflowCompileError, WorkflowDefinition, WorkflowEdgeDefinition, WorkflowEdgeProgram,
    WorkflowNodeDefinition, WorkflowNodeProgram, WorkflowOutputLatch, WorkflowOutputSubmission,
    WorkflowOutputTerminal, WorkflowPredicate, WorkflowProgram, WorkflowRun, WorkflowRunError,
    WorkflowRuntime, WorkflowTerminalState, WorkflowValue,
};

pub mod local_storage;

/// Role assigned when the Host opens a conversation.
#[derive(Clone)]
pub enum ConversationRole {
    /// A user-facing root conversation runtime.
    Root,
    /// A child runtime driven by a parent through parent guidance, turn
    /// permits, terminal seal and physical rollback.
    SubagentChild,
    /// A headless child runtime executing one Workflow-owned `AgentRun`:
    /// it carries the reserved output terminal plus turn
    /// permits/settlement/rollback, but never parent guidance or the
    /// terminal seal.
    WorkflowAgentRun {
        /// The reserved Workflow Agent terminal protocol; `None` for a
        /// schema-free run (`WorkflowChildTerminal::Text`) whose final
        /// reply is itself the result.
        output: Option<std::sync::Arc<dyn crate::runtime::workflow::WorkflowOutputTerminal>>,
    },
}

impl ConversationRole {
    pub(crate) const fn is_root(&self) -> bool {
        matches!(self, Self::Root)
    }

    pub(crate) const fn is_child(&self) -> bool {
        !self.is_root()
    }

    pub(crate) const fn workflow_output(
        &self,
    ) -> Option<&std::sync::Arc<dyn crate::runtime::workflow::WorkflowOutputTerminal>> {
        match self {
            Self::WorkflowAgentRun { output } => output.as_ref(),
            Self::Root | Self::SubagentChild => None,
        }
    }
}

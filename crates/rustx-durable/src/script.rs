//! Execution evidence scoped to one canonical Assistant block.
//! The revision fences competing controllers. Only the tool batch retires it.

use crate::ConversationStoreError;
use rustx_types::message::types::ToolCallOccurrenceRef;
use rustx_types::runtime::identity::AttemptId;
use rustx_types::tools::types::ToolInvocationId;

pub struct ParkDependencies {
    pub attempt: AttemptId,
    pub children: Vec<ToolInvocationId>,
}

/// One bounded handover receipt per Conversation. Only a `TurnStarted` still
/// at the journal head can grant continuation after a lost acknowledgement.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Handover {
    pub attempt: AttemptId,
    pub principal: rustx_types::runtime::identity::AgentId,
    pub assistant: rustx_types::runtime::identity::MessageId,
    pub turn: u32,
    pub binding: String,
    pub sequence: u64,
}

pub trait ScriptJournal: Send + Sync {
    fn script_approval_requested(
        &self,
        child: &ToolInvocationId,
    ) -> Result<bool, ConversationStoreError>;

    fn script_handover(&self) -> Result<Option<Handover>, ConversationStoreError>;

    /// Reads exactly one transition. A missing revision inside the head is corruption.
    fn script_transition(
        &self,
        owner: &ToolCallOccurrenceRef,
        revision: u64,
    ) -> Result<Option<String>, ConversationStoreError>;

    /// Atomically append all content chunks and their final record at the expected revision. A false result means a wait settled
    /// before the park transaction acquired ownership.
    fn commit_script_transition(
        &self,
        owner: &ToolCallOccurrenceRef,
        expected: u64,
        revisions: Vec<String>,
        park: Option<ParkDependencies>,
    ) -> Result<bool, ConversationStoreError>;
}

/// Frozen authority for a native root occurrence. No executor or credential
/// crosses the process boundary.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Admission {
    pub attempt: AttemptId,
    pub turn: u32,
    pub principal: rustx_types::runtime::identity::AgentId,
    pub invocation: rustx_types::tools::types::ToolInvocation,
    pub binding: String,
    pub post: Option<Box<crate::hooks::HookOccurrence>>,
}

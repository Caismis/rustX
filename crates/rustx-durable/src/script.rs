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

pub trait ScriptJournal: Send + Sync {
    /// Reads exactly one transition. A missing revision inside the head is corruption.
    fn script_transition(
        &self,
        owner: &ToolCallOccurrenceRef,
        revision: u64,
    ) -> Result<Option<String>, ConversationStoreError>;

    /// Append at the expected revision. A false result means a wait settled
    /// before the park transaction acquired ownership.
    fn commit_script_transition(
        &self,
        owner: &ToolCallOccurrenceRef,
        expected: u64,
        transition: String,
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
    pub approved: bool,
    pub binding: String,
    pub hooks: bool,
}

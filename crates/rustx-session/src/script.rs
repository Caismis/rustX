//! Execution evidence scoped to one canonical Assistant block.
//! The revision fences competing controllers. Only the tool batch retires it.

use rustx_identity::AttemptId;
use rustx_transcript::tools::types::ToolInvocationId;

pub struct ParkDependencies {
    pub attempt: AttemptId,
    pub children: Vec<ToolInvocationId>,
}

/// The continuation binding belongs to the next step after script tools.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Handover {
    pub principal: rustx_identity::AgentId,
    pub binding: String,
}

/// Frozen authority for a native root occurrence. No executor or credential
/// crosses the process boundary.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Admission {
    pub attempt: AttemptId,
    pub tool: crate::work::ToolIntent,
    pub binding: String,
}

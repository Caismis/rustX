use rustx_types::tools::invocation::ProgrammaticToolDisplay;
use rustx_types::tools::types::ToolExecutionStatus;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const PAGE_SIZE: usize = 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CodeModeObservation {
    pub total: usize,
    pub children: Vec<CodeModeChild>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_failure: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CodeModeChild {
    pub sequence: u32,
    pub name: String,
    pub tool_id: rustx_types::runtime::identity::ToolId,
    /// No input was prepared if cancellation won before preparation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Box<rustx_types::tools::types::ToolExecutionResult>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<Box<ProgrammaticToolDisplay>>,
    pub state: CodeModeChildState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum CodeModeChildState {
    Prepared,
    Running,
    Settled { status: ToolExecutionStatus },
    ControlFailed { reason: String },
}

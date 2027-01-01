//! Canonical tool registry and executor contracts for native and MCP tools.
//!
//! The tool plane owns the canonical [`ToolDefinition`](rustx_transcript::tools::types::ToolDefinition) contract, the
//! validating [`ToolRegistry`], the [`ToolExecutor`] boundary, the JSON
//! Schema validation and the model-facing schema compiler, the workspace
//! boundary, the managed tool-output store, the artifact store, the explicit
//! tool environment, the conversation-owned background registry, and the
//! conversation-owned task list. Native and MCP executor implementations
//! share exactly this contract; managed Python tool packages compile into
//! the MCP runtime (`python` module, Issue #174).
//! Native Read/Write/Edit/Grep/Find use the workspace root as their cwd and
//! accept ordinary absolute host paths. The locator remains the runtime's
//! read-only resolver for advertised managed-output paths; `ManagedToolOutput`
//! owns the separate model-mutation guard.

pub mod artifacts;
pub mod background;
pub(crate) mod capture;
pub(crate) mod code_mode;
pub mod environment;
#[cfg(test)]
pub mod execution_environment;
pub mod executor;
pub mod host;
pub mod invocation;
pub mod locator;
pub(crate) mod managed_import;
pub mod managed_output;
pub mod mcp;
pub mod native;
pub(crate) mod output;
pub mod python;
pub mod runtime;
pub(crate) mod text_input;
pub mod todo;
pub mod workspace;
#[cfg(test)]
pub(crate) use rustx_execution_client::workspace_python;

pub use native::{NativeToolPolicies, NativeToolResources, register_native_tools};

pub use artifacts::{ArtifactError, ArtifactStore, ArtifactWriter};
pub use background::{BackgroundDispatchOutcome, ConversationBackgroundRegistry};
pub use environment::{ToolEnvironment, ToolEnvironmentError};
pub use executor::{
    ASK_USER_TOOL_NAME, PreflightOutcome, PreparedInvocation, ToolExecutionContext, ToolExecutor,
    ToolPreflightError, ToolRegistry, ToolRegistryError,
};
pub use locator::LocatorError;
#[cfg(any(test, feature = "test-support"))]
pub use managed_output::{BackgroundOutput, ResultSpill};
pub use managed_output::{ManagedOutputError, ManagedToolOutput};
pub use runtime::ConversationToolRuntime;

pub use workspace::{Workspace, WorkspaceError};

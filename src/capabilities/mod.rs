//! The capability composition and coordination layer (M6).
//!
//! This layer owns the operational capability contract that M6 needs:
//!
//! - the immutable active [`CapabilitySnapshot`] (`snapshot` module);
//! - the RAII-style attempt capability lease ([`AttemptCapabilityLease`]);
//! - candidate preparation and the quiescent atomic commit boundary
//!   ([`CapabilityCoordinator`]);
//! - the exact M6 quiescence linearization point.
//!
//! # Ownership
//!
//! The layer depends on the runtime identity types, the Skill plane
//! (`crate::skills`), and the Tool plane (`crate::tools`); lower-level
//! runtime identity modules never depend upward on Skills.
//!
//! # M6 quiescence
//!
//! A capability activation/commit is legal only when there are zero active
//! [`AttemptCapabilityLease`] leases for that conversation.
//! Conversation-owned detached background executions do not count as
//! active attempt leases. Attempt lease acquisition and candidate
//! capability commit are serialized through the same synchronization
//! boundary (the coordinator state mutex):
//!
//! - attempt acquisition wins first → commit observes busy and cannot
//!   activate a new revision;
//! - commit wins first → the next attempt snapshots the new revision.
//!
//! There is no unchecked window between the deciding quiescence
//! observation and the active-snapshot swap, and no sleep-based
//! coordination. A candidate may be prepared independently; only its
//! activation respects the commit boundary. If candidate preparation or
//! commit fails, the current active revision remains authoritative, and a
//! candidate prepared from an obsolete base revision is rejected as stale.
//!
//! # Optional-source availability (Issue #81)
//!
//! Failure of an optional capability source (any one configured MCP server,
//! or any one managed Python tool package compiled into the MCP plane) is
//! not a preparation error: it is recorded as typed
//! [`CapabilitySourceState::Unavailable`] state keyed by stable
//! [`ToolSourceId`], and preparation continues with every other
//! source. Only successfully prepared capability objects enter the
//! committed active snapshot, and `CapabilityRevision` advances only when
//! the effective committed executable set changes — never because a
//! diagnostic reason changed.

pub(crate) use rustx_types::capabilities::availability;
pub mod source;
pub use source::ToolSourceId;
mod coordinator;
pub(crate) use rustx_types::capabilities::error;
pub use rustx_types::capabilities::selected;
pub mod selection;
mod snapshot;
mod tools;
pub(crate) use tools::inspect_profile;
#[cfg(test)]
pub(crate) use tools::select_definitions;

pub use availability::{
    CAPABILITY_FAILURE_REASON_MAX_BYTES, CapabilityAvailability, CapabilitySourceState,
    capability_failure_reason,
};
pub(crate) use coordinator::HookBindings;
#[cfg(all(test, feature = "mcp-fixture"))]
pub(crate) use coordinator::plugin_identity_tests::prepare_workflow_plugin;
pub use coordinator::{
    AttemptCapabilityLease, CapabilityCoordinator, CapabilityCoordinatorConfig, CapabilityObserver,
    CapabilityResourceInputs, PreparedCapabilityCandidate,
};
pub use error::{CapabilityCommitError, CapabilityPreparationError};
pub use selected::{SelectedCapabilityPlan, SelectedMaterializationError, SelectedSourceTool};
pub use snapshot::CapabilitySnapshot;
pub use tools::{AgentActivation, AvailableTool, AvailableToolCatalog, extension_provided_tool};

pub(crate) use coordinator::{
    McpPreparation, McpPreparationState, McpStartupDeadline, RuntimeCapabilityPublication,
    RuntimeRefreshAuthority,
};

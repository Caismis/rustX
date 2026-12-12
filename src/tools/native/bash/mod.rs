//! Native Agent Bash runs one non-interactive `/bin/bash -c` per invocation
//! under the Session's authorized Execution Client. Server admission and
//! durable ownership, physical START, and canonical result publication are
//! different commit points.
//!
//! The Client runs the shared process-supervisor kernel, with Client-side
//! cwd verification and cancellation/timeout settlement. Linux uses its
//! immutable process group and child-subreaper proof. macOS uses its own
//! process-group wait and does not claim Linux's containment guarantees.
//!
//! Capture decodes stdout and stderr independently before combining them,
//! keeps bounded previews, and reserves one Client-owned file before a job
//! is accepted. A foreground operation without a promotion stage allocates
//! a file only when the combined preview overflows. Read and Grep resolve
//! the continuation through the same Session and Conversation authority.
//! A failed capture can report only a readable prefix or unavailability.
//!
//! Foreground promotion transfers the Server's ownership of the existing
//! registration and capture. It does not restart Bash. Logical cancellation
//! and disconnect do not substitute for confirmed physical settlement.
//!
//! Explicit supervisor diagnostics fixtures exercise the same physical
//! supervisor helpers with instrumentation. The product tool registration
//! has no branch selecting those fixtures.

#[cfg(any(test, feature = "test-support"))]
mod capture;
mod executor;
#[cfg(any(test, feature = "test-support"))]
mod fixture;
pub(crate) mod handoff;
mod input;
mod remote;
#[cfg(test)]
mod tests;

use crate::tools::native::registration::{NativeToolRegistration, native_definition};
use crate::tools::types::ToolInvocationPolicy;

use input::BashInput;

use executor::BashTool;
#[cfg(test)]
pub(crate) use fixture::{BashTestControl, FixtureBashTool};
pub(crate) use remote::{BashCaptureOwner, BashOutputLocator, PreparedBash, operation_at};

/// The canonical model-facing name of the tool.
pub const NAME: &str = "bash";

/// The Workflow node contract. The native model projection keeps its own
/// diagnostic previews, independent of this complete business value.
#[must_use]
pub(super) fn output_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "exit_code": {"type": "integer"},
            "stdout": {
                "type": "object",
                "description": "Complete stdout as inline UTF-8 text or a sealed Session artifact with byte length and SHA-256.",
                "properties": {
                    "type": {"type":"string", "enum":["inline", "artifact"]},
                    "text": {"type":"string"},
                    "artifact_id": {"type":"string"},
                    "bytes": {"type":"integer"},
                    "sha256": {"type":"string"}
                },
                "required": ["type"],
                "additionalProperties": false
            },
            "stderr": {"type": "string"},
            "combined": {"type": "string"},
        },
        "required": ["exit_code", "stdout", "stderr", "combined"],
        "additionalProperties": false,
    })
}

/// Constructs the explicitly trusted executor used by external regression
/// fixtures. The `BashTool` wiring stays root-owned; the fixture control
/// itself is the supervisor package's physical diagnostics contract.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
#[must_use]
pub fn fixture_executor(
    control: rustx_process_supervisor::bash_supervisor::diagnostics::FixtureControl,
) -> std::sync::Arc<dyn crate::tools::executor::ToolExecutor> {
    std::sync::Arc::new(fixture::FixtureBashTool::with_diagnostic_fixture(control))
}

pub(super) fn definition(policy: ToolInvocationPolicy) -> crate::tools::types::ToolDefinition {
    native_definition::<BashInput>(
        "tool-bash",
        NAME,
        "Run one non-interactive Bash command in the workspace. Set arguments.command and optionally \
         arguments.description for a short UI label. Put optional elevation_reason beside arguments. \
         Foreground is the default. Set arguments.run_in_background to true for servers, watchers, or \
         long builds whose results you do not need yet. A still-running foreground command can move to \
         the background after 120 seconds or the configured hard deadline, whichever is shorter. An \
         explicit arguments.timeout sets the budget in seconds, capped at 600. Background jobs ignore it. \
         Background completion arrives in the conversation automatically. Do not sleep or poll. \
         For example, {\"arguments\":{\"command\":\"cargo build\",\"run_in_background\":true}}",
        policy,
    )
}

pub(super) fn registration(policy: ToolInvocationPolicy) -> NativeToolRegistration {
    NativeToolRegistration::new(definition(policy), std::sync::Arc::new(BashTool))
}

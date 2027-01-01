//! Native Agent Bash runs one non-interactive `/bin/bash -c` per invocation
//! under the Session's authorized Execution Client. Server admission and
//! durable ownership, physical START, and canonical result publication are
//! different commit points.
//!
//! The Client runs the shared process-supervisor kernel, with Client-side
//! cwd verification and cancellation settlement. Linux uses its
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

use crate::tools::executor::ToolRegistration;
use crate::tools::native::registration::{NativeToolRegistration, native_definition};
pub(crate) use remote::run as run_foreground_bash;
use rustx_transcript::tools::types::{
    TerminalPolicy, ToolDefinition, ToolInvocationPolicy, ToolOrigin,
};

use input::BashInput;

use executor::BashTool;
#[cfg(test)]
pub(crate) use fixture::{BashTestControl, FixtureBashTool};
pub(crate) use remote::{BashCaptureOwner, BashOutputLocator, PreparedBash, operation_at};

/// The canonical model-facing name of the tool.
pub const NAME: &str = "bash";

#[must_use]
pub(crate) fn workflow_output_schema() -> serde_json::Value {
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

pub(super) fn definition(
    policy: ToolInvocationPolicy,
) -> rustx_transcript::tools::types::ToolDefinition {
    native_definition::<BashInput>(
        "tool-bash",
        NAME,
        "Run non-interactive Bash in the workspace, including file searches. After 120 seconds by default, a running command continues as the same Job. Use run_in_background for immediate start. Do not restart or poll rapidly.",
        policy,
        remote::command_schema(),
    )
}

pub(crate) const BACKGROUND_FIELDS: [&str; 3] = ["run_in_background", "job_intent", "job_kind"];

fn command_schema(fixed: bool) -> serde_json::Value {
    let mut schema = (*super::input_schema::<BashInput>()).clone();
    let fields = schema["properties"].as_object_mut().expect("Bash input");
    for key in BACKGROUND_FIELDS {
        fields.remove(key);
    }
    fields.get_mut("timeout_seconds").expect("Bash timeout")["description"] = if fixed {
        "Stop the command and its descendants after this many seconds."
    } else {
        "Stop the command and its descendants after this many seconds. Defaults to 120."
    }
    .into();
    if fixed {
        schema["required"] = serde_json::json!(["command", "timeout_seconds"]);
    }
    schema
}

pub(crate) fn fixed_bash_input_schema() -> serde_json::Value {
    command_schema(true)
}

pub(crate) fn project_bash_definition(
    tool: &mut ToolDefinition,
    policy: TerminalPolicy,
    script: bool,
) {
    if tool.origin != ToolOrigin::Builtin || tool.id.as_str() != "tool-bash" {
        return;
    }
    if policy != TerminalPolicy::Background {
        tool.description =
            "Run non-interactive Bash in the workspace. Stop and settle the command on timeout."
                .into();
        tool.input_schema = command_schema(false).into();
        tool.output_schema = Some(remote::foreground_output_schema().into());
    } else if script {
        tool.description = "Run non-interactive Bash in the workspace. Foreground commands stop on timeout. Set run_in_background to start a Job explicitly.".into();
        let fields = &mut std::sync::Arc::make_mut(&mut tool.input_schema)["properties"];
        fields["timeout_seconds"]["description"] = "Foreground command deadline in seconds. Defaults to 120. Does not limit an explicit Job.".into();
    }
}

pub(crate) fn project_bash(
    mut registration: ToolRegistration,
    policy: TerminalPolicy,
    script: bool,
) -> ToolRegistration {
    project_bash_definition(&mut registration.definition, policy, script);
    registration
}

pub(super) fn registration(policy: ToolInvocationPolicy) -> NativeToolRegistration {
    NativeToolRegistration::new(definition(policy), std::sync::Arc::new(BashTool)).with_normalizer(
        |arguments| {
            BashInput::parse(arguments)?;
            Ok(arguments.clone())
        },
    )
}

//! Tool invocation fact vocabulary shared across layers.

use crate::tools::deadline::{ToolCancellationCause, ToolDeadlineKind, ToolSettlementCertainty};
use crate::tools::types::{
    ManagedOutputContinuation, ToolExecutionStatus, ToolProgress, ToolResultContent,
};

/// Full-value reply to a programmatic caller. This projection is invocation-local.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgrammaticInvocationResult {
    pub status: ToolExecutionStatus,
    pub settlement: ToolSettlementCertainty,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_output: Option<Box<ManagedOutputContinuation>>,
    #[serde(flatten)]
    pub output: ProgrammaticResultContent,
}

/// A full script payload, or an explicit projection outcome without partial data.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "projection", rename_all = "snake_case")]
pub enum ProgrammaticResultContent {
    Complete {
        #[serde(
            rename = "structuredContent",
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "present_json"
        )]
        structured_content: Option<serde_json::Value>,
        content: Vec<ToolResultContent>,
    },
    Unavailable,
}

fn present_json<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<serde_json::Value>, D::Error> {
    serde::Deserialize::deserialize(deserializer).map(Some)
}

/// Facts selected by the invocation owner, independently of caller framing.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InvocationFact {
    Deadline { kind: ToolDeadlineKind },
    CancellationRequested { cause: ToolCancellationCause },
    SettlementObserved { certainty: ToolSettlementCertainty },
    SettlementControlFailed { reason: String },
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProgrammaticToolDisplay {
    pub source: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_icons: Vec<McpIcon>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_icons: Vec<McpIcon>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpIcon {
    pub src: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sizes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<McpIconTheme>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum McpIconTheme {
    Light,
    Dark,
}

/// Native execution facts for callers without canonical `ToolCall` framing.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NativeInvocationFact {
    Prepared {
        tool_name: String,
        arguments_digest: String,
        /// Exact flat business input of an admitted programmatic call.
        #[serde(skip_serializing_if = "Option::is_none")]
        arguments: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<Box<ProgrammaticToolDisplay>>,
    },
    Started,
    Progress {
        progress: ToolProgress,
    },
    Lifecycle {
        fact: InvocationFact,
    },
    Completed {
        status: ToolExecutionStatus,
        /// Native child receipt, independent of the script return channel.
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<Box<crate::tools::types::ToolExecutionResult>>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn programmatic_result_wire_distinguishes_absence_from_every_json_value() {
        for structured_content in [
            None,
            Some(Value::Null),
            Some(json!(false)),
            Some(json!(0)),
            Some(json!([])),
            Some(json!({})),
            Some(json!(u64::MAX)),
        ] {
            let result = ProgrammaticInvocationResult {
                status: ToolExecutionStatus::Success,
                settlement: ToolSettlementCertainty::Confirmed,
                is_error: Some(false),
                managed_output: None,
                output: ProgrammaticResultContent::Complete {
                    structured_content: structured_content.clone(),
                    content: Vec::new(),
                },
            };
            let wire = serde_json::to_value(&result).unwrap();
            assert_eq!(wire.get("structuredContent"), structured_content.as_ref());
            assert_eq!(wire["isError"], false);
            assert_eq!(
                serde_json::from_value::<ProgrammaticInvocationResult>(wire).unwrap(),
                result
            );
        }
    }

    #[test]
    fn programmatic_identity_is_exact_and_has_no_canonical_call_alias() {
        use crate::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
        use crate::runtime::identity::{AttemptId, MessageId};
        use crate::tools::types::ToolInvocationId;
        let child = |attempt, message, block, child_sequence| ToolInvocationId::Programmatic {
            attempt_id: AttemptId::new(attempt),
            parent: ToolCallOccurrenceRef::new(
                MessageId::new(message),
                ContentBlockIndex::new(block),
            ),
            child_sequence,
        };
        let reference = child("attempt", "message", 2, 1);
        assert_ne!(reference, child("other", "message", 2, 1));
        assert_ne!(reference, child("attempt", "other", 2, 1));
        assert_ne!(reference, child("attempt", "message", 3, 1));
        assert_ne!(reference, child("attempt", "message", 2, 2));
        assert!(reference.canonical_call_id().is_none());
        let wire = serde_json::to_value(&reference).unwrap();
        assert_eq!(wire["caller"], "programmatic");
        assert_eq!(
            serde_json::from_value::<ToolInvocationId>(wire).unwrap(),
            reference
        );
    }
}

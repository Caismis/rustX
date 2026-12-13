//! Subagent admission vocabulary shared across layers.

use crate::runtime::identity::ToolCallId;
use crate::tools::types::ToolInvocationId;
use serde::{Deserialize, Serialize};

/// Truthful admission source. Client controls have no model `ToolCall` identity.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentActivationOrigin {
    CreationTool {
        invocation_id: ToolInvocationId,
    },
    MessageTool {
        invocation_id: ToolInvocationId,
    },
    ClientControl,
    Workflow {
        node_id: Box<crate::runtime::workflow::WorkflowNodeInstance>,
    },
}

impl AgentActivationOrigin {
    #[must_use]
    pub fn invocation_id(&self) -> Option<&ToolInvocationId> {
        match self {
            Self::CreationTool { invocation_id } | Self::MessageTool { invocation_id } => {
                Some(invocation_id)
            }
            Self::ClientControl | Self::Workflow { .. } => None,
        }
    }

    /// Only a direct model call has a canonical call ID of its own.
    #[must_use]
    pub fn tool_call_id(&self) -> Option<&ToolCallId> {
        self.invocation_id()
            .and_then(ToolInvocationId::canonical_call_id)
    }
}

/// The canonical typed name of one admitted subagent definition.
///
/// The keyspace is deliberately narrow: lowercase ASCII letters, digits,
/// `-`, and `_`, starting with a letter. A name is the model-facing routing
/// token, the durable ownership identity, and the Runtime Client projection
/// identity, so an ambiguous or shell-shaped spelling is rejected at the
/// configuration boundary rather than normalized later.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
#[derive(schemars::JsonSchema)]
pub struct SubagentName(String);

impl SubagentName {
    /// The maximum byte length of a canonical name.
    pub const MAX_BYTES: usize = 64;

    /// Parses one canonical subagent name.
    ///
    /// # Errors
    ///
    /// Returns the deterministic rejection detail of the first violated
    /// rule.
    pub fn parse(value: &str) -> Result<Self, SubagentNameError> {
        if value.is_empty() {
            return Err(SubagentNameError::Empty);
        }
        if value.len() > Self::MAX_BYTES {
            return Err(SubagentNameError::TooLong { bytes: value.len() });
        }
        match value.chars().next() {
            None => return Err(SubagentNameError::Empty),
            Some(first) if !first.is_ascii_lowercase() => {
                return Err(SubagentNameError::InvalidStart { found: first });
            }
            Some(_) => {}
        }
        if let Some(found) = value
            .chars()
            .find(|character| !matches!(character, 'a'..='z' | '0'..='9' | '-' | '_'))
        {
            return Err(SubagentNameError::InvalidCharacter { found });
        }
        Ok(Self(value.to_owned()))
    }

    /// The canonical name text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl core::fmt::Display for SubagentName {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SubagentName {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// A canonical subagent-name violation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentNameError {
    /// The name is empty.
    Empty,
    /// The name exceeds [`SubagentName::MAX_BYTES`].
    TooLong {
        /// The offending byte length.
        bytes: usize,
    },
    /// The name does not start with a lowercase ASCII letter.
    InvalidStart {
        /// The offending first character.
        found: char,
    },
    /// The name contains a character outside `[a-z0-9_-]`.
    InvalidCharacter {
        /// The offending character.
        found: char,
    },
}

impl core::fmt::Display for SubagentNameError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Empty => formatter.write_str("a subagent name must not be empty"),
            Self::TooLong { bytes } => write!(
                formatter,
                "a subagent name exceeds the {}-byte bound ({bytes} bytes)",
                SubagentName::MAX_BYTES
            ),
            Self::InvalidStart { found } => write!(
                formatter,
                "a subagent name must start with a lowercase ASCII letter, found {found:?}"
            ),
            Self::InvalidCharacter { found } => write!(
                formatter,
                "a subagent name accepts only [a-z0-9_-], found {found:?}"
            ),
        }
    }
}

impl std::error::Error for SubagentNameError {}

/// run after publication, so the registry must never supply these values.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InheritedExecutionPolicy {
    pub model_timeout: crate::model::deadline::ModelTimeoutPolicy,
    pub tool_deadline: crate::tools::deadline::ToolExecutionDeadlinePolicy,
}

/// UTF-8 bytes carried inline on the child result channel and in the parent inbox.
pub const REPORT_INLINE_BYTES: usize = 64 * 1024;

/// The text blocks of one exact final assistant commit, in order, without separators.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct ChildReportSource {
    pub attempt_id: crate::runtime::identity::AttemptId,
    pub message_id: crate::runtime::identity::MessageId,
    pub bytes: u64,
    pub sha256: String,
}

impl ChildReportSource {
    pub fn new(
        attempt_id: crate::runtime::identity::AttemptId,
        message_id: crate::runtime::identity::MessageId,
        answer: &str,
    ) -> Self {
        use sha2::{Digest, Sha256};
        Self {
            attempt_id,
            message_id,
            bytes: answer.len() as u64,
            sha256: format!("{:x}", Sha256::digest(answer.as_bytes())),
        }
    }

    pub fn matches(&self, answer: &str) -> bool {
        use sha2::{Digest, Sha256};
        self.bytes == answer.len() as u64
            && self.sha256 == format!("{:x}", Sha256::digest(answer.as_bytes()))
    }
}

/// Frozen by the parent before the first publication attempt. Large reports have
/// a sealed, parent-owned copy that survives child shutdown and reactivation.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct ChildReport {
    pub source: ChildReportSource,
    pub archive: Option<ReportArchive>,
}

#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct ReportArchive {
    pub artifact_id: crate::runtime::identity::ArtifactId,
    pub client_path: Option<std::path::PathBuf>,
    pub reader: crate::capabilities::selection::SourceExposure,
}

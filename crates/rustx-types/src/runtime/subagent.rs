//! Subagent admission vocabulary shared across layers.

use crate::runtime::identity::ToolCallId;
use crate::tools::types::ToolInvocationId;
use serde::{Deserialize, Serialize};

/// How the parent requested the report for one activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReportMode {
    Inbox,
    Wait,
    Once,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentDelivery {
    pub mode: ReportMode,
    pub attempt: crate::runtime::identity::AttemptId,
    pub direct: Option<crate::message::types::ToolCallOccurrenceRef>,
}

/// Truthful admission source. Client controls have no model `ToolCall` identity.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentActivationOrigin {
    CreationTool {
        invocation_id: ToolInvocationId,
        #[serde(skip_serializing_if = "Option::is_none")]
        delivery: Option<Box<AgentDelivery>>,
    },
    MessageTool {
        invocation_id: ToolInvocationId,
        #[serde(skip_serializing_if = "Option::is_none")]
        delivery: Option<Box<AgentDelivery>>,
    },
    ClientControl,
    Workflow {
        node_id: Box<crate::runtime::workflow::WorkflowNodeInstance>,
    },
}

impl AgentActivationOrigin {
    #[must_use]
    pub fn delivery(&self) -> Option<&AgentDelivery> {
        match self {
            Self::CreationTool { delivery, .. } | Self::MessageTool { delivery, .. } => {
                delivery.as_deref()
            }
            Self::ClientControl | Self::Workflow { .. } => None,
        }
    }

    #[must_use]
    pub fn once(&self) -> bool {
        self.delivery()
            .is_some_and(|route| route.mode == ReportMode::Once)
    }

    #[must_use]
    pub fn invocation_id(&self) -> Option<&ToolInvocationId> {
        match self {
            Self::CreationTool { invocation_id, .. } | Self::MessageTool { invocation_id, .. } => {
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
    /// Concrete routing identity selected only by an omitted profile.
    #[must_use]
    pub fn general_purpose() -> Self {
        Self("general-purpose".into())
    }

    #[must_use]
    pub fn is_builtin(&self) -> bool {
        matches!(self.as_str(), "general-purpose" | "explore")
    }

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

/// The canonical path of the only Agent that owns Agent controls.
pub const ROOT_AGENT_PATH: &str = "/root";

/// One model-facing task segment naming a durable child Agent under its parent.
///
/// The name is permanently bound to one durable Agent within its parent for
/// the Session lifetime. It is an address, never authority: callers resolve it
/// in their own scope before authorization.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct AgentTaskName(String);

impl AgentTaskName {
    /// The maximum byte length of one task segment.
    pub const MAX_BYTES: usize = 64;

    /// Parses one task segment.
    ///
    /// # Errors
    ///
    /// Returns the first violated rule.
    pub fn parse(value: &str) -> Result<Self, AgentTaskNameError> {
        if value.is_empty() {
            return Err(AgentTaskNameError::Empty);
        }
        if value.len() > Self::MAX_BYTES {
            return Err(AgentTaskNameError::TooLong { bytes: value.len() });
        }
        if let Some(found) = value
            .chars()
            .find(|character| !matches!(character, 'a'..='z' | '0'..='9' | '_'))
        {
            return Err(AgentTaskNameError::InvalidCharacter { found });
        }
        Ok(Self(value.to_owned()))
    }

    /// The readable default `<profile>_<ordinal>`, normalized to a valid
    /// segment and truncated so the ordinal suffix always fits.
    #[must_use]
    pub fn fallback(profile: &SubagentName, ordinal: u64) -> Self {
        let suffix = format!("_{ordinal}");
        let prefix: String = profile
            .as_str()
            .chars()
            .map(|character| if character == '-' { '_' } else { character })
            .take(Self::MAX_BYTES - suffix.len())
            .collect();
        Self(format!("{prefix}{suffix}"))
    }

    /// The segment text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The canonical task path under the Root Agent.
    #[must_use]
    pub fn canonical_path(&self) -> String {
        format!("{ROOT_AGENT_PATH}/{}", self.0)
    }

    /// Resolves a model-supplied Agent address in the Root Agent's scope:
    /// a bare child name or its canonical path. A valid path never reaches
    /// beyond the caller's direct children.
    ///
    /// # Errors
    ///
    /// Rejects malformed segments, traversal and every other path.
    pub fn resolve_address(address: &str) -> Result<Self, AgentTaskNameError> {
        Self::resolve_child(&[], address)
    }

    /// Resolves one child relative to a trusted caller path below `/root`.
    ///
    /// # Errors
    /// Rejects malformed names and paths outside the caller's direct children.
    pub fn resolve_child(caller: &[Self], address: &str) -> Result<Self, AgentTaskNameError> {
        let segment = if let Some(path) = address.strip_prefix('/') {
            let mut parts = path.split('/');
            if parts.next() != Some(&ROOT_AGENT_PATH[1..])
                || !caller
                    .iter()
                    .all(|name| parts.next() == Some(name.as_str()))
            {
                return Err(AgentTaskNameError::OutsideScope);
            }
            let child = parts.next().ok_or(AgentTaskNameError::OutsideScope)?;
            if parts.next().is_some() {
                return Err(AgentTaskNameError::OutsideScope);
            }
            child
        } else {
            address
        };
        if segment.contains('/') {
            return Err(AgentTaskNameError::OutsideScope);
        }
        Self::parse(segment)
    }
}

impl core::fmt::Display for AgentTaskName {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for AgentTaskName {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// A task-name or Agent-address violation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentTaskNameError {
    Empty,
    TooLong {
        bytes: usize,
    },
    InvalidCharacter {
        found: char,
    },
    /// The path is not a direct child of the caller.
    OutsideScope,
}

impl core::fmt::Display for AgentTaskNameError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Empty => formatter.write_str("an Agent name must not be empty"),
            Self::TooLong { bytes } => write!(
                formatter,
                "an Agent name exceeds {} bytes ({bytes} bytes)",
                AgentTaskName::MAX_BYTES
            ),
            Self::InvalidCharacter { found } => write!(
                formatter,
                "an Agent name accepts only lowercase letters, digits and underscores, found {found:?}"
            ),
            Self::OutsideScope => write!(
                formatter,
                "an Agent address must be a child name or {ROOT_AGENT_PATH}/<name>"
            ),
        }
    }
}

impl std::error::Error for AgentTaskNameError {}

#[test]
fn nested_task_names_resolve_only_within_the_callers_scope() {
    let backend = [AgentTaskName::parse("backend").unwrap()];
    let relative = AgentTaskName::resolve_child(&backend, "reviewer").unwrap();
    assert_eq!(
        AgentTaskName::resolve_child(&backend, "/root/backend/reviewer"),
        Ok(relative)
    );
    for address in [
        "/root/reviewer",
        "/root/other/reviewer",
        "../reviewer",
        "/root/backend//reviewer",
        "reviewer/a1",
    ] {
        assert!(AgentTaskName::resolve_child(&backend, address).is_err());
    }
    assert!(AgentTaskName::resolve_address("/root/backend/reviewer").is_err());
}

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

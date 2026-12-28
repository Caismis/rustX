//! Workflow-owned identity, run-instance and limit contracts shared with
//! tool and scheduler types.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};
#[cfg(any(test, feature = "test-fixtures"))]
use serde_json::Value;

pub mod scheduled;

/// The reserved Tool name of the Workflow Agent terminal protocol.
pub const WORKFLOW_OUTPUT_TOOL_NAME: &str = "workflow_output";

/// Runtime-owned identity, independent of model `ToolCall` text.
/// Retained with the canonical outer result, not with an execution owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(schemars::JsonSchema)]
pub struct WorkflowToolIdentity {
    pub workflow_id: WorkflowId,
    pub program_digest: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowDeadlineSource {
    Workflow,
    Ancestor,
}

/// Frozen wall-clock projection. Execution uses the native monotonic deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowDeadline {
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub started_at_millis: u64,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub effective_millis: u64,
    pub source: WorkflowDeadlineSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub settled_at_millis: Option<u64>,
}

/// A real native execution origin. Scheduled work has no Human Attempt.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkflowRunOrigin {
    Tool {
        attempt_id: rustx_identity::AttemptId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        occurrence: Option<crate::message::types::ToolCallOccurrenceRef>,
    },
    Programmatic {
        attempt_id: rustx_identity::AttemptId,
        parent: crate::message::types::ToolCallOccurrenceRef,
        child_sequence: u32,
    },
    Scheduled {
        start_id: scheduled::lifecycle::ScheduledWorkflowStartId,
    },
}
impl WorkflowRunOrigin {
    /// Each coordinate is included in journal and node identities.
    #[must_use]
    pub fn has_valid_components(&self) -> bool {
        fn valid(component: &str) -> bool {
            !component.is_empty() && component.len() <= MAX_RUN_ID_COMPONENT_BYTES
        }
        match self {
            Self::Tool {
                attempt_id,
                occurrence,
            } => {
                valid(attempt_id.as_str())
                    && occurrence
                        .as_ref()
                        .is_none_or(|call| valid(call.assistant_message_id.as_str()))
            }
            Self::Programmatic {
                attempt_id, parent, ..
            } => valid(attempt_id.as_str()) && valid(parent.assistant_message_id.as_str()),
            Self::Scheduled { start_id } => valid(start_id.as_str()),
        }
    }

    #[must_use]
    pub fn attempt_id(&self) -> Option<&rustx_identity::AttemptId> {
        match self {
            Self::Tool { attempt_id, .. } | Self::Programmatic { attempt_id, .. } => {
                Some(attempt_id)
            }
            Self::Scheduled { .. } => None,
        }
    }
}
impl From<rustx_identity::AttemptId> for WorkflowRunOrigin {
    fn from(attempt_id: rustx_identity::AttemptId) -> Self {
        Self::Tool {
            attempt_id,
            occurrence: None,
        }
    }
}
impl std::fmt::Display for WorkflowRunOrigin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tool { attempt_id, .. } => write!(f, "tool:{attempt_id}"),
            Self::Programmatic {
                attempt_id,
                parent,
                child_sequence,
            } => write!(
                f,
                "programmatic:{attempt_id}:{}:{}:{child_sequence}",
                parent.assistant_message_id, parent.block_index
            ),
            Self::Scheduled { start_id } => write!(f, "scheduled:{start_id}"),
        }
    }
}

/// Runtime-owned identity, independent of model `ToolCall` text.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
pub struct WorkflowRunId {
    /// Owning conversation.
    pub conversation_id: rustx_identity::ConversationId,
    /// Real Tool or durable Scheduled origin, unique across recovery.
    pub origin: WorkflowRunOrigin,
    /// WorkflowRuntime-owned invocation ordinal, allocated at run admission.
    pub invocation: u64,
}

/// Static source location; never a concrete execution authority.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
pub struct WorkflowDefinitionPath {
    pub workflow_id: WorkflowId,
    /// Pairs of Loop owner node and the fixed child key `body`; empty for root.
    pub blocks: Vec<String>,
}

/// A concrete block instance. Root starts at zero; each Loop appends its one-based iteration.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
pub struct WorkflowBlockInstance {
    pub run: WorkflowRunId,
    pub definition: WorkflowDefinitionPath,
    pub invocations: Vec<u32>,
}

impl WorkflowBlockInstance {
    /// Structural identity only. The frozen compiler policy bounds each run's depth.
    #[must_use]
    pub fn has_valid_nesting(&self) -> bool {
        self.definition.blocks.len().is_multiple_of(2)
            && self.invocations.len() == self.definition.blocks.len() / 2 + 1
    }
}

/// One concrete node visit in an owning block instance.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
pub struct WorkflowNodeInstance {
    pub block: WorkflowBlockInstance,
    pub node: String,
    pub visit: u32,
}

/// Bounded block/node observation; live state stays in the executor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum WorkflowExecutionOutcome {
    Completed,
    Failed,
    Cancelled,
    Denied,
    TimedOut,
    OutcomeUnknown,
}

/// Why a Loop finished, as Dify's `completed_reason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum WorkflowLoopExit {
    /// The break condition held or an Exit Loop node ran.
    LoopBreak,
    /// It ran `loop_count` rounds.
    LoopCompleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowLimit {
    Steps,
    Agents,
    ModelCalls,
    RetainedData,
}

impl fmt::Display for WorkflowNodeInstance {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}:{}:{:?}:{}:{}",
            format_args!("{}:{}", self.block.run.origin, self.block.run.invocation),
            self.block.definition.blocks.join("."),
            self.block.invocations,
            self.node,
            self.visit
        )
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
#[must_use]
pub fn test_instance(workflow: &str, node: &str) -> WorkflowNodeInstance {
    WorkflowNodeInstance {
        block: WorkflowBlockInstance {
            run: WorkflowRunId {
                conversation_id: rustx_identity::ConversationId::new(
                    "conv_47f0e826-cb00-7b0b-8ce4-af52ffdacf51",
                ),
                origin: (rustx_identity::AttemptId::new("test-workflow-execution")).into(),
                invocation: 1,
            },
            definition: WorkflowDefinitionPath {
                workflow_id: WorkflowId::parse(workflow).expect("test workflow"),
                blocks: Vec::new(),
            },
            invocations: vec![0],
        },
        node: node.into(),
        visit: 0,
    }
}

/// A root block as a Loop or Iteration body: no input or output, no Return,
/// and its Start renamed `loop_start` so it hides no root node.
#[cfg(any(test, feature = "test-fixtures"))]
#[must_use]
pub fn test_body(block: &Value) -> Value {
    let rename = |id: &str, start: &str| {
        if id == start {
            "loop_start".to_owned()
        } else {
            id.to_owned()
        }
    };
    let nodes = block["nodes"].as_object().expect("nodes");
    let start = nodes
        .iter()
        .find(|(_, node)| node["type"] == "start")
        .expect("Start")
        .0
        .clone();
    let kept = nodes
        .iter()
        .filter(|(_, node)| node["type"] != "return")
        .map(|(id, node)| (rename(id, &start), node.clone()))
        .collect::<serde_json::Map<_, _>>();
    let edges = block["edges"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|edge| kept.contains_key(&rename(edge["to"].as_str().unwrap_or_default(), &start)))
        .map(|edge| {
            let mut edge = edge.clone();
            edge["from"] = rename(edge["from"].as_str().unwrap_or_default(), &start).into();
            edge
        })
        .collect::<Vec<_>>();
    serde_json::json!({"nodes": kept, "edges": edges})
}

/// The maximum serialized executable definition, excluding file presentation.
pub const MAX_WORKFLOW_BYTES: usize = 16 * 1024 * 1024;
/// Deployment defaults. Workflow source and Tool arguments cannot set policy.
pub const MAX_WORKFLOW_NODES: usize = 256;
/// Default nesting budget, with the root at depth zero.
pub const MAX_BLOCK_DEPTH: usize = 8;

/// Trusted compiler capacity, independent of dynamic execution cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowCompilePolicy {
    pub nodes: usize,
    pub block_depth: usize,
    /// Maximum nodes in an activation proof operation.
    pub activation_nodes: usize,
}

impl Default for WorkflowCompilePolicy {
    fn default() -> Self {
        Self {
            nodes: MAX_WORKFLOW_NODES,
            block_depth: MAX_BLOCK_DEPTH,
            activation_nodes: 65_536,
        }
    }
}

/// Cumulative admissions for one run. Parallelism is shared across ready
/// graph nodes and nested Iteration rounds.
/// A zero call budget forbids that class of effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowRunPolicy {
    pub steps: u32,
    pub agent_runs: u32,
    pub model_calls: u32,
    pub rendered_prompt_bytes: u32,
    pub parallel: u32,
}

impl Default for WorkflowRunPolicy {
    fn default() -> Self {
        Self {
            steps: 4096,
            agent_runs: 256,
            model_calls: 256,
            rendered_prompt_bytes: 1024 * 1024,
            parallel: 10,
        }
    }
}

/// Frozen by the native owner when compiling a resource generation. Workflow
/// documents and invocation arguments never grant or override this policy.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct WorkflowPolicy {
    pub compile: WorkflowCompilePolicy,
    pub run: WorkflowRunPolicy,
}

/// The maximum number of path components in one explicit reference.
pub const MAX_REFERENCE_COMPONENTS: usize = 32;
/// Maximum expression/schema/value nesting.
pub const MAX_VALUE_DEPTH: usize = 32;
/// Inline value budget in UTF-8 bytes of compact JSON, including escapes and punctuation.
pub const MAX_VALUE_BYTES: usize = 1024 * 1024;
/// Live inputs, locals, exports and overlapping constructions across one run.
pub const MAX_LOCAL_BYTES: usize = 4 * 1024 * 1024;
/// Bound on each native run identity component; static keys have separate bounds.
pub const MAX_RUN_ID_COMPONENT_BYTES: usize = 256;
/// Retained text per native failure or branch diagnostic, excluding its key.
pub const MAX_WORKFLOW_DIAGNOSTIC_BYTES: usize = 1024;
/// The reserved Tool-id namespace of model-facing Workflow Tools.
///
/// Workflow Tools are concrete parent-plane capabilities, but they are not
/// selectable child capabilities: rejecting this namespace at the named
/// Subagent resolution boundary keeps Workflow-to-Workflow composition out
/// of the v1 language and child materialization path.
pub const WORKFLOW_TOOL_ID_PREFIX: &str = "tool-workflow-";

/// The configured workflow identity.
///
/// This is both the catalog key and the eventual model-facing Tool name. It
/// is deliberately not repeated inside YAML.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
#[derive(schemars::JsonSchema)]
pub struct WorkflowId(String);

impl WorkflowId {
    /// Parses one configured workflow identity.
    ///
    /// # Errors
    ///
    /// Returns [`WorkflowIdError`] when the identity is empty, too long, or
    /// contains a character outside the bounded lowercase id alphabet.
    pub fn parse(value: &str) -> Result<Self, WorkflowIdError> {
        if value.is_empty() {
            return Err(WorkflowIdError::Empty);
        }
        if value.len() > 64 {
            return Err(WorkflowIdError::TooLong(value.len()));
        }
        if value == WORKFLOW_OUTPUT_TOOL_NAME {
            return Err(WorkflowIdError::ReservedModelName);
        }
        let Some(first) = value.chars().next() else {
            return Err(WorkflowIdError::Empty);
        };
        if !first.is_ascii_lowercase() {
            return Err(WorkflowIdError::InvalidCharacter(first));
        }
        if let Some(found) = value
            .chars()
            .find(|character| !matches!(character, 'a'..='z' | '0'..='9' | '-' | '_'))
        {
            return Err(WorkflowIdError::InvalidCharacter(found));
        }
        Ok(Self(value.to_owned()))
    }

    /// The canonical identity text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for WorkflowId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

impl fmt::Display for WorkflowId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A workflow identity violation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowIdError {
    /// The identity is empty.
    Empty,
    /// The identity exceeds the bounded key size.
    TooLong(usize),
    /// The identity contains an unsupported character.
    InvalidCharacter(char),
    /// The identity is reserved for the Workflow Agent terminal protocol.
    ReservedModelName,
}

impl fmt::Display for WorkflowIdError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("workflow id must not be empty"),
            Self::TooLong(bytes) => write!(formatter, "workflow id is too long ({bytes} bytes)"),
            Self::InvalidCharacter(character) => write!(
                formatter,
                "workflow id accepts lowercase [a-z0-9_-] and found {character:?}"
            ),
            Self::ReservedModelName => write!(
                formatter,
                "workflow id {WORKFLOW_OUTPUT_TOOL_NAME:?} is reserved for Workflow Agent terminalization"
            ),
        }
    }
}

impl std::error::Error for WorkflowIdError {}

/// The published Workflow read-model vocabulary carried in event payloads.
pub mod read_model {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    /// What a node is currently waiting for.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    #[derive(JsonSchema)]
    pub enum WorkflowWait {
        Tool,
        Agent,
        Model,
        Capacity,
        Questionnaire,
        Approval,
        Review,
        Settlement,
    }

    /// The fixed Workflow node kinds.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    #[derive(JsonSchema)]
    pub enum WorkflowNodeKind {
        ReadContent,
        Template,
        List,
        Aggregate,
        Classifier,
        Block,
        Agent,
        Model,
        Tool,
        Branch,
        Start,
        Review,
        Loop,
        Iteration,
        LoopEnd,
        Assigner,
        Return,
    }
}

/// A control-flow port of a fixed Workflow node.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorkflowPort {
    /// The true successor.
    True,
    /// The false successor.
    False,
    /// An additional named ELIF exit.
    Case(String),
    /// The ordinary outgoing port.
    Next,
    /// A Model's failure exit under its fail-branch strategy.
    Fail,
}

use serde::Serializer;

impl WorkflowPort {
    #[must_use]
    pub fn case(id: &str) -> Self {
        if id == "true" {
            Self::True
        } else {
            Self::Case(id.to_owned())
        }
    }
}

impl Serialize for WorkflowPort {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(match self {
            Self::True => "true",
            Self::False => "false",
            Self::Next => "next",
            Self::Fail => "fail",
            Self::Case(id) => id,
        })
    }
}

impl schemars::JsonSchema for WorkflowPort {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "WorkflowPort".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        serde_json::json!({"anyOf":[{"type":"boolean"},{"type":"string","minLength":1,"maxLength":64,"pattern":"^[A-Za-z0-9_-]+$"}]})
            .try_into()
            .expect("schema object")
    }
}

impl<'de> Deserialize<'de> for WorkflowPort {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum RawPort {
            Boolean(bool),
            Text(String),
        }
        match RawPort::deserialize(deserializer)? {
            RawPort::Boolean(true) => Ok(Self::True),
            RawPort::Boolean(false) => Ok(Self::False),
            RawPort::Text(text) => match text.as_str() {
                "true" => Ok(Self::True),
                "false" => Ok(Self::False),
                "next" => Ok(Self::Next),
                "fail" => Ok(Self::Fail),
                _ if valid_local_key(&text) => Ok(Self::Case(text)),
                _ => Err(serde::de::Error::custom("invalid workflow edge port")),
            },
        }
    }
}

/// Whether a string is a valid local Workflow key (port, label, node id).
#[must_use]
pub fn valid_local_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

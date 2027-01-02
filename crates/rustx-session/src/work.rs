//! Unfinished work and the identities needed to continue it.
use crate::StoreError;
use chrono::{DateTime, Utc};
use rustx_events::types::SubagentOwnershipKind;
use rustx_identity::{
    AttemptId, ConversationId, MessageId, RequestId, SubagentId, ToolCallId, ToolExecutionId,
    ToolId,
};
use rustx_transcript::message::types::{InboundKind, MessageBlock, UserMessageBlock, UserSource};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RetryWait {
    pub due_ms: i64,
    pub delay_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DeferredPoll {
    Waiting {
        handle: rustx_model::stream::DeferredHandle,
        due_ms: i64,
    },
    Fetching(rustx_model::stream::DeferredHandle),
}

/// A correction retains the input turn. Overflow must install its own
/// compaction before the retry is announced. The task stores only the
/// address of the failed request, while the Host receives its payload.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rebuild<T> {
    Corrective,
    Compact(T),
    Activate,
    Prepared,
}

/// The single foreground task. Large inputs are addressed by immutable
/// position or identity. A ready step never needs a transcript search.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum Step {
    Begin {
        #[serde(default)]
        adoptions: Vec<u64>,
    },
    Prepare {
        #[serde(default)]
        adoptions: Vec<u64>,
    },
    Request {
        poll: Option<DeferredPoll>,
        correction: Option<u64>,
    },
    Retry {
        wait: RetryWait,
        poll: Option<DeferredPoll>,
        correction: Option<u64>,
    },
    Rebuild {
        stage: Rebuild<u64>,
        correction: Option<u64>,
        poll: Option<DeferredPoll>,
    },
    Tools {
        assistant: MessageId,
        pre: Option<String>,
        post: Option<Box<crate::hooks::HookOccurrence>>,
    },
    AfterTools {
        #[serde(default)]
        adoptions: Vec<u64>,
        post: Option<String>,
        anchor: rustx_transcript::durable::canonical::TranscriptCursor,
        assistant: MessageId,
        script: Option<crate::script::Handover>,
    },
    Stop,
    Complete,
    Failed {
        poll: Option<DeferredPoll>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub cancelled: bool,
    pub goal: Option<rustx_transcript::goal::GoalRef>,
    pub malformed_batches: u32,
    pub attempt: Option<AttemptId>,
    pub closed_turn: u32,
    pub stop: Option<Box<rustx_transcript::hooks::StopBoundary>>,
    pub step: Step,
    pub interrupted_runs: u32,
    pub request: Option<RequestId>,
}

impl Task {
    #[must_use]
    pub fn adoptions(&self) -> &[u64] {
        match &self.step {
            Step::Begin { adoptions }
            | Step::Prepare { adoptions }
            | Step::AfterTools { adoptions, .. } => adoptions,
            _ => &[],
        }
    }

    #[must_use]
    pub fn deferred(&self) -> Option<&DeferredPoll> {
        match &self.step {
            Step::Request { poll, .. }
            | Step::Retry { poll, .. }
            | Step::Rebuild { poll, .. }
            | Step::Failed { poll } => poll.as_ref(),
            _ => None,
        }
    }

    #[must_use]
    pub fn retry(&self) -> Option<RetryWait> {
        match self.step {
            Step::Retry { wait, .. } => Some(wait),
            _ => None,
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct OpenWork {
    pub(crate) has_imports: bool,
    pub task: Option<Task>,
    pub background: Vec<BackgroundEvidence>,
    pub subagents: Vec<SubagentEvidence>,
    pub highest_subagent_ordinal: u64,
    pub latest_primary_request: Option<RequestId>,
}

/// Select a replacement in canonical adoption order. Only Human input can
/// replace an established task, including a delegation earlier in this batch.
pub fn batch_task(
    adopted: &[MessageBlock],
    has_task: bool,
    verified_fleet: impl Fn(&MessageId) -> Result<bool, StoreError>,
) -> Result<Option<&UserMessageBlock>, StoreError> {
    let inputs = adopted.iter().filter_map(|block| match block {
        MessageBlock::User(message) if message.kind == InboundKind::Message => Some(message),
        _ => None,
    });
    let human = inputs
        .clone()
        .rfind(|message| message.source == UserSource::Human);
    if human.is_some() || has_task {
        return Ok(human);
    }
    for message in inputs {
        match message.source {
            UserSource::Agent { .. } | UserSource::Session { .. } => return Ok(Some(message)),
            UserSource::Fleet if verified_fleet(&message.id)? => return Ok(Some(message)),
            _ => {}
        }
    }
    Ok(None)
}

pub(crate) struct PendingCall {
    pub assistant: u64,
    pub occurrence: rustx_transcript::message::types::ToolCallOccurrenceRef,
    pub id: ToolCallId,
    pub tool: ToolId,
    pub attempt: Option<AttemptId>,
}

pub(crate) struct PublishedResult {
    pub position: Option<u64>,
    pub result: std::sync::Arc<rustx_transcript::tools::types::ToolExecutionResult>,
}

pub(crate) enum CallState {
    Started(Option<Box<ToolResume>>),
    Completed(PublishedResult),
}

pub(crate) type Calls = BTreeMap<(AttemptId, ToolCallId), CallTask>;

pub(crate) struct CallTask {
    pub tool_id: ToolId,
    pub state: CallState,
}

/// What durable evidence says about one detached background execution whose
/// terminal publication is not committed.
#[derive(Debug, PartialEq, Eq)]
pub struct BackgroundEvidence {
    pub intent: rustx_transcript::tools::background::JobIntent,
    /// Durable event sequence is the semantic acceptance order.
    pub sequence: u64,
    /// The detached execution identity.
    pub execution_id: ToolExecutionId,
    /// The model-facing Job handle.
    pub job_id: rustx_identity::JobId,
    /// The model-facing tool name frozen at dispatch time.
    pub tool_name: String,
}

/// What durable evidence says about one owned subagent child whose
/// terminal publication is not committed (Issue #60).
///
/// A v1 child is one-shot process-local work: the evidence exists so a
/// restart can settle the ownership honestly as interrupted, never to
/// reattach to or replay the old child process.
#[derive(Debug, PartialEq, Eq)]
pub struct SubagentEvidence {
    /// The owned subagent identity.
    pub subagent_id: SubagentId,
    /// The child agent identity (the provenance its successful result
    /// would have carried).
    pub child_agent_id: rustx_identity::AgentId,
    /// The child's own durable conversation identity.
    pub child_conversation_id: ConversationId,
    /// The model-issued tool call that delegated the work.
    pub origin: rustx_events::runtime::subagent::AgentActivationOrigin,
    /// The canonical named-agent identity frozen at start (Issue #144).
    pub agent: String,
    /// The deterministic definition digest frozen at start (Issue #144).
    ///
    /// Recovery reports the definition the child *actually* started with,
    /// never the definition the current catalog happens to hold for that
    /// name.
    pub definition_digest: String,
    /// The deterministic **effective execution profile** digest frozen at
    /// start (Issue #258).
    ///
    /// Read from the durable ownership fact for the same reason: an
    /// authorized invocation override may have specialized this child away
    /// from the role's defaults, and neither the current role definition nor
    /// the current resource generation can reproduce that decision.
    pub profile_digest: String,
    /// The terminal domain frozen at child admission. Recovery must preserve
    /// this boundary: a Workflow child is settled directly and never turned
    /// into a parent inbound notification.
    pub ownership: SubagentOwnershipKind,
    /// The ownership event timestamp, retained as the immutable start time
    /// of the recovered registry projection.
    pub started_at: DateTime<Utc>,
    /// The Session execution binding frozen before ownership committed.
    pub workspace: std::path::PathBuf,
}

#[derive(Debug, Clone)]
pub struct ToolStart {
    pub id: ToolCallId,
    pub resume: Option<Box<ToolResume>>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ToolResume {
    Read(ToolIntent),
    Rejoin { tool: ToolIntent, binding: String },
}

/// The normalized call shared by approval, repeatable read and script recovery.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ToolIntent {
    pub principal: rustx_identity::AgentId,
    pub turn: u32,
    pub invocation: rustx_transcript::tools::types::ToolInvocation,
}

#[derive(Default, Clone, Copy)]
pub struct BatchPolicy<'a> {
    pub pre: Option<&'a crate::hooks::HookOccurrence>,
    pub post: Option<&'a crate::hooks::HookOccurrence>,
    pub malformed_batches: u32,
}

/// The non-historical inputs for one foreground scheduling decision.
pub struct DispatchState {
    pub task: Option<Task>,
    pub next_attempt: u64,
    pub admission: rustx_kernel::Admission,
    pub received: u64,
    pub scheduled: Option<crate::workflow::scheduled::lifecycle::ScheduledWorkflowHead>,
}

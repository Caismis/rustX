//! Native projection/control types and the internal Runtime Client envelopes.
//!
//! The only external product control protocol is [`crate::app_server::protocol`].
//! These envelopes are the typed request surface of one native
//! [`RuntimeClientHost`](super::host::RuntimeClientHost) and the wire of the
//! child-owned, read-only live inspection socket; no process exposes them as
//! a client protocol and they carry no Session catalog control.
//! This module originally established the projection boundary in Issue #37.
//! It is deliberately **not** the internal runtime fact vocabulary
//! ([`RuntimeEvent`](crate::events::types::RuntimeEvent)) and not the
//! compiled manifest protocol (`crate::protocol`): the Runtime Client
//! projection defines its own external shapes, its own versioning, its own
//! cursor domain, and its own error model. Internal `RuntimeEvent` schema
//! evolution can therefore never break the Runtime Client wire contract by
//! construction.
//!
//! # Protocol version
//!
//! [`RUNTIME_CLIENT_PROTOCOL_VERSION`] is independent from
//! [`MANIFEST_SCHEMA_VERSION`](crate::protocol::manifest::MANIFEST_SCHEMA_VERSION),
//! the crate version, and any future Event Journal schema. Attachment
//! initialization performs explicit version negotiation; versions other than
//! [`RUNTIME_CLIENT_PROTOCOL_VERSION`] are rejected explicitly.
//!
//! # Envelope
//!
//! The envelope is a transport-neutral JSON-RPC-style message model:
//!
//! ```text
//! request(id, method + typed params)
//! response(id, result | error)
//! event(cursor + RuntimeClientEvent payload) — no request id exists
//! ```
//!
//! Request ids are scoped to exactly one attachment. Notifications never
//! fabricate request ids: [`RuntimeClientProtocolEvent`] structurally has
//! no `id` field. Every concrete protocol method is client-initiated; the
//! envelope remains structurally capable of peer-initiated requests in a
//! later protocol version.
//!
//! No transport lives here: the internal JSONL framing belongs to Issue #38.
//! App Server's stdio JSONL and WebSocket transports consume App Server, not
//! these envelopes.
//!
//! Native Approval responses are deliberately finite and provider-neutral.
//! They contain no replacement `ToolCall` identity or argument channel; the
//! owning Agent Loop resumes the original prepared invocation only after its
//! own cancellation/start frontier permits it.

use std::fmt;

use serde::{Deserialize, Serialize};

use super::event::RuntimeClientEvent;
use crate::message::types::UserContentBlock;
use crate::model::session::SessionModelConfig;
use crate::observation::transcript::{RuntimeClientTranscriptCursor, RuntimeClientTranscriptPage};
use crate::runtime::identity::{AgentId, AttemptId, ConversationId, MessageId, ToolExecutionId};
use crate::runtime::inbound::InboundSequence;
use crate::runtime::interaction::{InteractionRef, InteractionResponse};

/// The current Runtime Client Protocol version.
///
/// Deliberately independent from the manifest schema version and the crate
/// version: representing or changing this version never implies anything about
/// internal types.
///
/// Version 89 combines cursor-relative projection edits with native asynchronous Compaction inspection.
/// Version 90 includes native Hook Trace facts, dispositions, and continuation context.
/// Version 92 removes the itemized historical projection detail read.
/// Version 93 carries model retry recovery and Code Mode child observations.
/// Version 95 exposes supervised Jobs, Goal activation and whole-list Todo replacements.
/// Version 96 carries Code Mode directory edits and reset provenance.
/// Version 97 adds Session handles to Job observations and supervised controls.
/// Version 98 expresses timeouts, waits and deadlines in seconds.
pub const RUNTIME_CLIENT_PROTOCOL_VERSION: u16 = 98;

/// The external cursor of the Runtime Client observation stream.
///
/// A cursor identifies one position in the externally visible
/// `RuntimeClientEvent` sequence: cursor `C` means "every Runtime Client
/// event through event `C` has been applied to the snapshot". It is:
///
/// - monotonic within the Runtime Client observation stream;
/// - **not** an alias of `u64`;
/// - **not** the mailbox [`InboundSequence`];
/// - **not** [`RuntimeEventEnvelope::sequence`](crate::events::types::RuntimeEventEnvelope);
/// - **not** any future Event Journal sequence;
/// - owned by the runtime observation stream, so it survives attachment
///   detach/reconnect;
/// - independent of its numeric representation: protocol versioning never
///   derives anything from cursor encoding.
///
/// Cursor allocation is committed by exactly one linearization owner (the
/// Runtime Client projection) together with event publication; overflow
/// fails explicitly and never wraps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
#[derive(schemars::JsonSchema)]
pub struct RuntimeClientCursor(u64);

impl RuntimeClientCursor {
    /// Creates a cursor from a raw value.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the raw cursor value.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for RuntimeClientCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The identity of one Runtime Client attachment.
///
/// Distinct from [`ConversationId`], [`AttemptId`], [`RuntimeClientCursor`],
/// and request ids: one attachment is one client session, and reconnecting
/// always receives a new attachment identity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
#[derive(schemars::JsonSchema)]
pub struct AttachmentId(String);

impl AttachmentId {
    /// Creates an attachment identity from a string value.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The attachment identity as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AttachmentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A request id scoped to exactly one attachment.
///
/// Request ids do not carry across attachments: a fresh attachment starts
/// a fresh request-id scope. The id is opaque correlation data chosen by
/// the client; the runtime never interprets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(u64);

impl RequestId {
    /// Creates a request id from a raw value.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the raw request id value.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// One client-initiated Runtime Client protocol request.
///
/// The `method` tag is the stable protocol discriminator; every method
/// carries its typed params. Unknown fields and unknown methods are
/// rejected on deserialization.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimeClientRequest {
    /// Typed native Goal control; clients never own Goal state or admission.
    Goal {
        id: RequestId,
        control: crate::goal::GoalControl,
    },
    /// Negotiate protocol version and admit the attachment.
    Initialize {
        /// Attachment-scoped request id.
        id: RequestId,
        /// The Runtime Client Protocol version the client speaks.
        protocol_version: u16,
    },
    /// Submit one inbound user message.
    ///
    /// The runtime owns authoritative metadata (message identity, inbound
    /// sequencing, timestamp, provenance). A successful response means the
    /// message was accepted/admitted — never that the assistant finished.
    SubmitInbound {
        /// Attachment-scoped request id.
        id: RequestId,
        /// The inbound content blocks.
        content: Vec<UserContentBlock>,
    },
    /// Request cancellation of the current attempt.
    ///
    /// Acceptance is not terminal settlement: actual settlement is owned by
    /// the Agent Loop and observed asynchronously through Runtime Client
    /// events.
    CancelCurrentAttempt {
        /// Attachment-scoped request id.
        id: RequestId,
    },
    /// Manually compact the current canonical context while the runtime is
    /// idle. The response awaits the runtime-owned maintenance operation's
    /// terminal result.
    CompactContext {
        /// Attachment-scoped request id.
        id: RequestId,
        /// Optional focus hints for the summary, bounded in UTF-8 bytes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instructions: Option<String>,
    },

    /// Answer one live native interaction through the runtime-owned
    /// coordinator. The response has no tool-argument replacement channel.
    InteractionRespond {
        /// Attachment-scoped request id.
        id: RequestId,
        /// The full routed interaction identity.
        interaction: InteractionRef,
        /// The finite typed response.
        response: InteractionResponse,
    },
    /// Read one bounded authoritative checkpoint at its native cut and cursor.
    CheckpointGet {
        /// Attachment-scoped request id.
        id: RequestId,
    },
    /// Read finite Trace records and exact own lifecycle interests.
    TracePageGet {
        id: RequestId,
        before: Option<crate::observation::trace::TraceCursor>,
        limit: usize,
        records: Vec<crate::observation::trace::TraceCursor>,
    },
    /// Read one bounded durable transcript page. `before_cursor` is the
    /// exclusive boundary for older history; omitting it returns the newest
    /// page. To continue walking backward, pass the previous response's
    /// `next_cursor` unchanged. This read does not advance the Runtime Client
    /// observation cursor.
    TranscriptPageGet {
        /// Attachment-scoped request id.
        id: RequestId,
        /// The exclusive older-history boundary returned by the prior page's
        /// `next_cursor`, when walking toward older history.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_cursor: Option<RuntimeClientTranscriptCursor>,
        /// Requested page size.
        limit: usize,
    },
    /// Subscribe to Runtime Client events after a cursor.
    ///
    /// A successful subscription observes every subsequently published
    /// event after `after_cursor`; an unserviceable cursor fails explicitly
    /// with `resync_required` (the stream never silently jumps).
    SubscribeEvents {
        /// Attachment-scoped request id.
        id: RequestId,
        /// The last cursor the client already observed.
        after_cursor: RuntimeClientCursor,
    },
    ObserveEvents {
        id: RequestId,
        after_cursor: RuntimeClientCursor,
    },
    ContentRead {
        id: RequestId,
        content_ref: crate::observation::content::ContentRef,
        offset: u64,
        max_bytes: u32,
    },
    CheckpointPageGet {
        id: RequestId,
        cut: crate::observation::cut::CheckpointReadCut,
        domain: String,
        offset: u64,
        limit: usize,
    },
    WorkflowTraceNode {
        id: RequestId,
        cut: crate::observation::cut::CheckpointReadCut,
        instance: crate::runtime::workflow::WorkflowNodeInstance,
    },
    CheckpointValueRead {
        id: RequestId,
        cut: crate::observation::cut::CheckpointReadCut,
        domain: String,
        item_offset: u64,
        path: Vec<String>,
        offset: u64,
        max_bytes: u32,
    },
    /// Read an immutable pending interaction at its originating runtime.
    InteractionPageGet {
        id: RequestId,
        interaction: InteractionRef,
        path: Vec<String>,
        offset: u64,
        limit: usize,
    },
    /// Read exact bounded structural bytes from the originating coordinator.
    InteractionValueRead {
        id: RequestId,
        interaction: InteractionRef,
        path: Vec<String>,
        offset: u64,
        max_bytes: u32,
    },

    /// Inspect the active capability projection.
    CapabilityGet {
        /// Attachment-scoped request id.
        id: RequestId,
    },
    /// Read the safe public model catalog: which models and reasoning
    /// profiles this runtime can select.
    ///
    /// This exists so a client never reads `rustx.toml` itself. The result
    /// carries no credential, no adapter internal, and no compat
    /// implementation object.
    ModelCatalogGet {
        /// Attachment-scoped request id.
        id: RequestId,
    },
    /// Read the authoritative session model state.
    ModelGet {
        /// Attachment-scoped request id.
        id: RequestId,
    },
    /// Replace a standalone conversation's in-memory model configuration.
    /// Durable Session runtimes reject this request with `InvalidState`; select
    /// through the native Session owner (`session/setModel`) instead.
    ///
    /// This is a whole-state replacement, never a patch. Validation is
    /// transactional: an invalid update changes nothing and publishes
    /// nothing. A valid update may occur while an attempt is running; it
    /// affects **future admissions only**, and the running attempt keeps the
    /// model it froze at its own admission.
    ModelSet {
        /// Attachment-scoped request id.
        id: RequestId,
        /// The complete desired session model configuration.
        config: Box<SessionModelConfig>,
    },
    SupervisedJobs {
        id: RequestId,
        #[serde(default)]
        offset: usize,
    },
    JobOutput {
        id: RequestId,
        job_id: crate::runtime::identity::JobId,
        #[serde(default)]
        wait: bool,
        timeout_seconds: Option<rustx_execution_protocol::Seconds>,
    },
    JobKill {
        id: RequestId,
        job_id: crate::runtime::identity::JobId,
        reason: Option<String>,
    },
    JobStatus {
        id: RequestId,
        job_id: ToolExecutionId,
    },
    JobList {
        id: RequestId,
        #[serde(default)]
        active_only: bool,
        cursor: Option<String>,
    },
    JobWait {
        id: RequestId,
        job_id: ToolExecutionId,
    },
    JobCancel {
        id: RequestId,
        job_id: ToolExecutionId,
    },
    AgentStatus {
        id: RequestId,
        agent_id: crate::runtime::identity::AgentId,
    },
    AgentList {
        id: RequestId,
    },
    AgentObserve {
        id: RequestId,
        agent_id: AgentId,
        after: Option<super::agent_observation::AgentObservationCursor>,
    },
    AgentStatistics {
        id: RequestId,
        agent_id: crate::runtime::identity::AgentId,
    },
    AgentSendMessage {
        attachments: Vec<crate::message::content::UploadedFileRef>,
        id: RequestId,
        agent_id: crate::runtime::identity::AgentId,
        message: String,
    },
    AgentWait {
        id: RequestId,
        agent_id: crate::runtime::identity::AgentId,
    },
    AgentInterrupt {
        id: RequestId,
        agent_id: crate::runtime::identity::AgentId,
    },
    AgentTrace {
        id: RequestId,
        agent_id: crate::runtime::identity::AgentId,
        before: Option<crate::observation::trace::TraceCursor>,
        limit: usize,
        records: Vec<crate::observation::trace::TraceCursor>,
    },
    AgentTraceDetail {
        id: RequestId,
        agent_id: crate::runtime::identity::AgentId,
        record_id: String,
    },
    TraceLocateTool {
        id: RequestId,
        locator: super::trace::TraceToolLocator,
    },
    TraceLocateWorkflow {
        id: RequestId,
        run_id: crate::runtime::workflow::WorkflowRunId,
    },
    AgentTraceLocateWorkflow {
        id: RequestId,
        agent_id: crate::runtime::identity::AgentId,
        run_id: crate::runtime::workflow::WorkflowRunId,
    },
    AgentTraceLocateTool {
        id: RequestId,
        agent_id: crate::runtime::identity::AgentId,
        locator: super::trace::TraceToolLocator,
    },
    AgentTranscript {
        id: RequestId,
        agent_id: crate::runtime::identity::AgentId,
        at: crate::durable::reading::ConversationWindowAt,
        limit: usize,
    },
    AgentTurns {
        id: RequestId,
        agent_id: crate::runtime::identity::AgentId,
        offset: Option<usize>,
        limit: usize,
    },
    /// Release the attachment.
    Detach {
        /// Attachment-scoped request id.
        id: RequestId,
    },
    /// Request local-runtime shutdown.
    ///
    /// Shutdown is not detach: it closes new semantic admission, requests
    /// runtime-owned cancellation, and resolves only after the conversation
    /// runtime reaches quiescence.
    Shutdown {
        /// Attachment-scoped request id.
        id: RequestId,
    },
}

impl RuntimeClientRequest {
    /// The attachment-scoped request id of the request.
    #[must_use]
    pub fn id(&self) -> RequestId {
        match self {
            Self::Initialize { id, .. }
            | Self::Goal { id, .. }
            | Self::SubmitInbound { id, .. }
            | Self::CancelCurrentAttempt { id, .. }
            | Self::CompactContext { id, .. }
            | Self::InteractionRespond { id, .. }
            | Self::CheckpointGet { id, .. }
            | Self::ObserveEvents { id, .. }
            | Self::ContentRead { id, .. }
            | Self::CheckpointPageGet { id, .. }
            | Self::WorkflowTraceNode { id, .. }
            | Self::CheckpointValueRead { id, .. }
            | Self::InteractionPageGet { id, .. }
            | Self::InteractionValueRead { id, .. }
            | Self::TranscriptPageGet { id, .. }
            | Self::TracePageGet { id, .. }
            | Self::SubscribeEvents { id, .. }
            | Self::CapabilityGet { id, .. }
            | Self::ModelCatalogGet { id, .. }
            | Self::ModelGet { id, .. }
            | Self::ModelSet { id, .. }
            | Self::SupervisedJobs { id, .. }
            | Self::JobOutput { id, .. }
            | Self::JobKill { id, .. }
            | Self::JobStatus { id, .. }
            | Self::JobList { id, .. }
            | Self::JobWait { id, .. }
            | Self::JobCancel { id, .. }
            | Self::AgentStatus { id, .. }
            | Self::AgentList { id, .. }
            | Self::AgentObserve { id, .. }
            | Self::AgentStatistics { id, .. }
            | Self::AgentSendMessage { id, .. }
            | Self::AgentWait { id, .. }
            | Self::AgentInterrupt { id, .. }
            | Self::AgentTrace { id, .. }
            | Self::AgentTraceDetail { id, .. }
            | Self::TraceLocateTool { id, .. }
            | Self::TraceLocateWorkflow { id, .. }
            | Self::AgentTraceLocateWorkflow { id, .. }
            | Self::AgentTraceLocateTool { id, .. }
            | Self::AgentTranscript { id, .. }
            | Self::AgentTurns { id, .. }
            | Self::Detach { id, .. }
            | Self::Shutdown { id, .. } => *id,
        }
    }

    /// The stable method discriminator.
    #[must_use]
    pub fn method(&self) -> &'static str {
        match self {
            Self::Initialize { .. } => "initialize",
            Self::SubmitInbound { .. } => "submit_inbound",
            Self::CancelCurrentAttempt { .. } => "cancel_current_attempt",
            Self::Goal { .. } => "goal",
            Self::CompactContext { .. } => "compact_context",
            Self::InteractionRespond { .. } => "interaction_respond",
            Self::CheckpointGet { .. } => "checkpoint_get",
            Self::ObserveEvents { .. } => "observe_events",
            Self::ContentRead { .. } => "content_read",
            Self::CheckpointPageGet { .. } => "checkpoint_page_get",
            Self::WorkflowTraceNode { .. } => "workflow_trace_node",
            Self::CheckpointValueRead { .. } => "checkpoint_value_read",
            Self::InteractionPageGet { .. } => "interaction_page_get",
            Self::InteractionValueRead { .. } => "interaction_value_read",
            Self::TranscriptPageGet { .. } => "transcript_page_get",
            Self::TracePageGet { .. } => "trace_page_get",
            Self::SubscribeEvents { .. } => "subscribe_events",
            Self::CapabilityGet { .. } => "capability_get",
            Self::ModelCatalogGet { .. } => "model_catalog_get",
            Self::ModelGet { .. } => "model_get",
            Self::ModelSet { .. } => "model_set",
            Self::SupervisedJobs { .. } => "supervised_jobs",
            Self::JobOutput { .. } => "job_output",
            Self::JobKill { .. } => "job_kill",
            Self::JobStatus { .. } => "job_status",
            Self::JobList { .. } => "job_list",
            Self::JobWait { .. } => "job_wait",
            Self::JobCancel { .. } => "job_cancel",
            Self::AgentStatus { .. } => "agent_status",
            Self::AgentList { .. } => "agent_list",
            Self::AgentObserve { .. } => "agent_observe",
            Self::AgentStatistics { .. } => "agent_statistics",
            Self::AgentSendMessage { .. } => "agent_send_message",
            Self::AgentWait { .. } => "agent_wait",
            Self::AgentInterrupt { .. } => "agent_interrupt",
            Self::AgentTrace { .. } => "agent_trace",
            Self::AgentTraceDetail { .. } => "agent_trace_detail",
            Self::TraceLocateTool { .. } => "trace_locate_tool",
            Self::TraceLocateWorkflow { .. } => "trace_locate_workflow",
            Self::AgentTraceLocateWorkflow { .. } => "agent_trace_locate_workflow",
            Self::AgentTraceLocateTool { .. } => "agent_trace_locate_tool",
            Self::AgentTranscript { .. } => "agent_transcript",
            Self::AgentTurns { .. } => "agent_turns",
            Self::Detach { .. } => "detach",
            Self::Shutdown { .. } => "shutdown",
        }
    }

    /// The Child inspection socket exposes only bounded observation reads.
    pub(crate) fn is_inspection_read(&self) -> bool {
        matches!(
            self,
            Self::CheckpointGet { .. }
                | Self::TracePageGet { .. }
                | Self::CheckpointPageGet { .. }
                | Self::WorkflowTraceNode { .. }
                | Self::CheckpointValueRead { .. }
                | Self::TraceLocateTool { .. }
                | Self::TraceLocateWorkflow { .. }
                | Self::InteractionPageGet { .. }
                | Self::InteractionValueRead { .. }
                | Self::ContentRead { .. }
                | Self::ObserveEvents { .. }
                | Self::SubscribeEvents { .. }
                | Self::Detach { .. }
        )
    }

    /// Whether this request must run through the async semantic endpoint.
    #[must_use]
    pub fn requires_async(&self) -> bool {
        matches!(
            self,
            Self::SubmitInbound { .. }
                | Self::TraceLocateTool { .. }
                | Self::TraceLocateWorkflow { .. }
                | Self::AgentTraceLocateWorkflow { .. }
                | Self::InteractionPageGet { .. }
                | Self::InteractionValueRead { .. }
                | Self::AgentStatistics { .. }
                | Self::ObserveEvents { .. }
                | Self::AgentObserve { .. }
                | Self::AgentTrace { .. }
                | Self::AgentTraceDetail { .. }
                | Self::AgentTraceLocateTool { .. }
                | Self::CompactContext { .. }
                | Self::InteractionRespond { .. }
                | Self::JobOutput { .. }
                | Self::JobKill { .. }
                | Self::JobWait { .. }
                | Self::JobCancel { .. }
                | Self::AgentSendMessage { .. }
                | Self::AgentWait { .. }
                | Self::AgentInterrupt { .. }
                | Self::Shutdown { .. }
        )
    }

    /// Whether this request changes conversation, runtime, or lifecycle
    /// authority. Read-only inspection attachments reject these
    /// requests before dispatch; protocol reads and `detach` remain allowed.
    #[must_use]
    pub fn is_mutating(&self) -> bool {
        if let Self::Goal { control, .. } = self {
            return !matches!(control, crate::goal::GoalControl::Show);
        }
        matches!(
            self,
            Self::SubmitInbound { .. }
                | Self::CancelCurrentAttempt { .. }
                | Self::CompactContext { .. }
                | Self::InteractionRespond { .. }
                | Self::ModelSet { .. }
                | Self::JobKill { .. }
                | Self::JobCancel { .. }
                | Self::AgentSendMessage { .. }
                | Self::AgentInterrupt { .. }
                | Self::Shutdown { .. }
        )
    }
}

/// One Runtime Client Protocol response.
///
/// Exactly one of `result`/`error` is present. The request id is echoed
/// from the corresponding request, so responses correlate correctly even
/// under request pipelining.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeClientResponse {
    /// The echoed attachment-scoped request id.
    pub id: RequestId,
    /// The method result, when the request succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<RuntimeClientResult>,
    /// The typed protocol error, when the request failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RuntimeClientError>,
}

/// The typed success payloads of the Runtime Client protocol.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimeClientResult {
    /// Authoritative durable Goal state after an operation.
    GoalMutation {
        reference: Option<crate::goal::GoalRef>,
    },
    /// `initialize` succeeded: the attachment is admitted and the initial
    /// bounded read-only identity/capability receipt is returned.
    Initialized {
        /// The fresh attachment identity.
        attachment_id: AttachmentId,
        /// The conversation this runtime serves.
        conversation_id: ConversationId,
        /// The agent executed by attempts of this runtime.
        agent_id: AgentId,
        activation_id: Option<crate::runtime::identity::SubagentId>,
        protocol_version: u16,
        read_only: bool,
        capabilities: Vec<String>,
    },
    /// `submit_inbound` succeeded: the message was accepted/admitted.
    InboundAccepted {
        /// The runtime-assigned canonical message identity.
        message_id: MessageId,
        /// The mailbox-assigned inbound sequence.
        inbound_sequence: InboundSequence,
    },
    /// `cancel_current_attempt` succeeded: cancellation was requested. This
    /// is acceptance, never terminal settlement.
    AttemptCancellationAccepted {
        /// The attempt cancellation was requested for.
        attempt_id: AttemptId,
    },
    /// This invocation committed its native context checkpoint.
    ContextCompacted {
        /// Always present on success: the exact receipt for this invocation,
        /// independently of the latest published context.
        compaction: Option<crate::observation::head::RuntimeClientCompactionView>,
    },
    /// No historical material was eligible; no checkpoint was committed.
    ContextCompactionSkipped,

    /// `interaction_respond` succeeded: the coordinator accepted the one
    /// terminal response transition.
    InteractionResponseAccepted {
        /// The full routed interaction identity.
        interaction: InteractionRef,
    },
    /// One bounded native read cut.
    Checkpoint {
        checkpoint: Box<super::checkpoint::RuntimeClientCheckpoint>,
    },
    /// `transcript_page_get` succeeded.
    ProjectionPage {
        page: super::projection_history::ProjectionPage,
    },
    /// Bounded read-only Trace page of summary records.
    TracePage {
        page: crate::observation::trace::TracePage,
        /// Complete input prefix examined, including missing and duplicate interests.
        refreshed: usize,
    },
    TraceToolLocation {
        location: Option<super::trace::TraceToolLocation>,
    },
    TraceWorkflowLocation {
        location: Option<super::trace::TraceWorkflowLocation>,
    },
    TranscriptWindow {
        window: Box<super::snapshot::ConversationWindow>,
    },
    ConversationTurns {
        page: crate::observation::turn::ObservedTurnPage,
    },
    TranscriptPage {
        /// The bounded durable transcript page.
        page: RuntimeClientTranscriptPage,
    },
    ContentChunk {
        chunk: crate::observation::content::ContentChunk,
    },
    CheckpointPage {
        page: super::checkpoint::CheckpointPage,
    },
    WorkflowTraceNode {
        node: Option<crate::durable::observation::WorkflowTraceNode>,
    },
    DomainPage {
        page: super::checkpoint::CheckpointPage,
    },
    CheckpointValueChunk {
        chunk: super::checkpoint::CheckpointValueChunk,
    },
    /// Source-owned finite descriptors; key previews never grant read authority.
    InteractionFields {
        interaction: InteractionRef,
        path: Vec<String>,
        total: u64,
        fields: Vec<InteractionFieldItem>,
        next_offset: Option<u64>,
    },
    InteractionValueChunk {
        interaction: InteractionRef,
        path: Vec<String>,
        offset: u64,
        bytes_base64: String,
        readable_end: u64,
        next_offset: Option<u64>,
    },

    EventBatch {
        after_cursor: RuntimeClientCursor,
        cursor: RuntimeClientCursor,
        events: Vec<RuntimeClientProtocolEvent>,
    },
    /// `subscribe_events` succeeded.
    Subscribed {
        /// The cursor the subscription resumes after.
        after_cursor: RuntimeClientCursor,
    },
    /// `capability_get` succeeded: the active capability projection.
    /// `model_catalog_get` succeeded: the safe selectable-model view.
    /// `model_get` succeeded: the authoritative session model state.
    /// Standalone model selection committed; durable Sessions use their native Session owner.
    ///
    /// This finite receipt confirms commitment. Read the current model through
    /// its bounded domain; an admitted attempt retains its frozen model.
    ModelSet,
    SupervisedJobs {
        jobs: Vec<crate::tools::background::JobSnapshot>,
        next_offset: Option<usize>,
    },
    JobOutput {
        result: Box<crate::tools::background::JobOutput>,
    },
    JobKill {
        result: Box<crate::tools::background::JobKill>,
    },
    JobPage {
        page: super::snapshot::RuntimeClientJobPage,
    },
    JobCancellationAccepted {
        job_id: crate::runtime::identity::ToolExecutionId,
    },
    AgentInterruptionAccepted {
        agent_id: crate::runtime::identity::AgentId,
        activation_id: Option<crate::runtime::identity::SubagentId>,
    },
    JobOutcome {
        job_id: ToolExecutionId,
        state: crate::tools::background::BackgroundLifecycle,
    },

    AgentObserve {
        observation: super::agent_observation::AgentObservation,
    },
    AgentStatistics {
        metrics: crate::observation::statistics::AgentStatistics,
    },

    AgentMessage {
        accepted: crate::runtime::subagent::AgentMessageAccepted,
    },
    AgentWait {
        agent_id: crate::runtime::identity::AgentId,
        activation_id: Option<crate::runtime::identity::SubagentId>,
        outcome: Option<crate::runtime::subagent::SubagentState>,
    },
    /// `detach` succeeded.
    Detached,
    /// `shutdown` succeeded: the conversation runtime reached quiescence.
    ShutdownCompleted,
}

/// One bounded member descriptor from the immutable pending source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InteractionFieldItem {
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub offset: u64,
    pub key: Option<String>,
    pub key_complete: bool,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub key_bytes: Option<u64>,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub encoded_bytes: u64,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub children: u64,
    pub value: Option<serde_json::Value>,
    pub deferred: bool,
}

/// The typed protocol-visible errors of the Runtime Client protocol.
///
/// Every protocol-visible failure maps to one category; provider SDK
/// errors and internal synchronization failures are never exposed as
/// protocol structure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimeClientError {
    /// An input may have committed; reconcile its native correlation before any new submission.
    OutcomeUnknown,
    /// A newer Session binding superseded the model selection's fence.
    ModelSelectionConflict,
    /// The negotiated protocol version is not supported by this runtime.
    UnsupportedProtocolVersion {
        /// The version this runtime speaks.
        supported: u16,
        /// The version the client requested.
        requested: u16,
    },
    /// The request arrived without an admitted attachment.
    NotAttached,
    /// The request payload is malformed or contradictory.
    InvalidRequest {
        /// Human-readable detail.
        message: String,
    },
    /// No attempt is currently cancellable.
    NoCurrentAttempt,

    /// The interaction was no longer pending. Duplicate, stale, pre-crash,
    /// and post-quiescent responses all use this bounded contract.
    InteractionNotPending {
        /// The stale routed interaction identity.
        interaction: InteractionRef,
    },
    /// The response was typed but invalid for the pending interaction.
    InteractionInvalidResponse {
        /// The bounded validation diagnostic.
        message: String,
    },
    /// The response left the interaction pending map, but its durable settled
    /// fact could not commit (Issue #109). The interaction is settled
    /// fail-closed and the decision granted no authority; the client is told
    /// rather than shown an acceptance the durable audit does not support.
    InteractionAuditFailed {
        /// The routed interaction whose settlement was not durably recorded.
        interaction: InteractionRef,
    },
    /// The runtime has not been activated for an `ApprovalMode` update.
    ApprovalModeInactive,
    /// The runtime's durability authority rejected an `ApprovalMode` update.
    ApprovalModeDurabilityFailed {
        /// The bounded durability diagnostic.
        message: String,
    },
    /// The referenced background execution does not exist in the
    /// authoritative conversation registry.
    UnknownBackgroundExecution {
        /// The referenced execution identity.
        execution_id: ToolExecutionId,
    },
    /// The handle names no Job in the supervision scope.
    UnknownJob {
        job_id: crate::runtime::identity::JobId,
    },
    /// The owner still holds the Job and could not confirm physical settlement.
    JobSettlementUnconfirmed {
        job_id: crate::runtime::identity::JobId,
        message: String,
    },
    /// The supervised Job's owner exhausted terminal publication.
    SupervisedJobPublicationAbandoned {
        job_id: crate::runtime::identity::JobId,
    },
    /// The captured Job owner exhausted terminal publication and cannot make
    /// further lifecycle progress. Its candidate is not a durable terminal.
    JobPublicationAbandoned {
        job_id: ToolExecutionId,
    },
    /// The input frame was provably not written; no input was delivered.
    AgentNotDelivered {
        agent_id: crate::runtime::identity::AgentId,
    },
    /// An input write was attempted, but canonical acceptance was not acknowledged.
    /// Automatic replay could duplicate user guidance.
    AgentDeliveryUnknown {
        agent_id: crate::runtime::identity::AgentId,
    },
    /// Message admission is closed during settlement or activation reservation.
    AgentStopping {
        agent_id: crate::runtime::identity::AgentId,
    },
    /// No autonomous transition can make this Agent available; explicit repair is required.
    AgentSettlement {
        agent_id: crate::runtime::identity::AgentId,
    },
    UnknownAgent {
        agent_id: crate::runtime::identity::AgentId,
    },
    /// The referenced subagent child does not exist in the authoritative
    /// conversation registry (Issue #60).
    UnknownSubagent {
        /// The referenced subagent identity.
        subagent_id: crate::runtime::identity::SubagentId,
    },
    /// The requested cursor is not serviceable by the bounded projection
    /// replay buffer; the client must take a fresh snapshot from the runtime
    /// projection. The durable Event Journal is not represented by this
    /// cursor.
    ResyncRequired {
        /// The cursor the client asked to resume after.
        after_cursor: RuntimeClientCursor,
        /// The oldest cursor the runtime can still serve.
        earliest_serviceable: RuntimeClientCursor,
    },
    ObservationUnavailable {
        message: String,
    },
    ObservationCapacityExceeded,
    Auxiliary {
        reason: crate::runtime::auxiliary::submission::AuxiliaryFailure,
    },
    ContentSourceUnavailable,
    /// The requested byte range lies outside the authorized source frontier.
    InvalidRange,
    ReadCutExpired,
    /// The runtime is shutting down and no longer admits inbound work.
    RuntimeShutdown,
    /// Direct `turn/steer` was not admitted because the expected Turn is stale or not steerable.
    SteerUnavailable,
    /// The operation is impossible in the current authoritative runtime
    /// state.
    InvalidState {
        /// Human-readable detail.
        message: String,
    },
    /// A model configuration update could not be resolved, or new work was
    /// refused because the Session's published catalog does not admit its
    /// configured selection.
    ///
    /// The request was rejected as a whole: no session state changed and no
    /// model-configuration event was published. The message never carries a
    /// credential.
    InvalidModelConfiguration {
        /// Human-readable detail.
        message: String,
    },
    /// The Runtime Client observation stream is exhausted.
    ProjectionExhausted,
    /// A runtime-internal failure prevented the operation; no provider
    /// detail is exposed.
    RuntimeFailure {
        /// Human-readable detail.
        message: String,
    },
}

impl RuntimeClientError {
    pub(crate) fn content_read_error(error: crate::durable::ConversationStoreError) -> Self {
        let result = match error {
            crate::durable::ConversationStoreError::InvalidContentRange => Self::InvalidRange,
            _ => Self::ContentSourceUnavailable,
        };
        drop(error);
        result
    }
    pub(crate) fn observation_collection_error(
        error: crate::runtime::identity::ObservationCollectionReadError,
    ) -> Self {
        use crate::runtime::identity::ObservationCollectionReadError;
        match error {
            ObservationCollectionReadError::CutExpired => Self::ReadCutExpired,
            ObservationCollectionReadError::InvalidRequest(message) => Self::InvalidRequest {
                message: message.into(),
            },
            ObservationCollectionReadError::Unavailable(message) => Self::ObservationUnavailable {
                message: message.into(),
            },
        }
    }
    pub(crate) fn observation_read_error(
        error: rustx_durable::read_layout::ObservationReadError,
    ) -> Self {
        match error {
            rustx_durable::read_layout::ObservationReadError::InvalidRequest(message)
            | rustx_durable::read_layout::ObservationReadError::InvalidRange(message) => {
                Self::InvalidRequest {
                    message: message.into(),
                }
            }
            rustx_durable::read_layout::ObservationReadError::Unavailable(message) => {
                Self::ObservationUnavailable {
                    message: message.into(),
                }
            }
        }
    }
    /// Observation failures preserve the store's cut/source distinction. A
    /// storage fault cannot request replay repair of an otherwise valid cut.
    pub(crate) fn tool_terminal_unavailable(
        error: crate::observation::tool::ToolTerminalUnavailable,
    ) -> Self {
        Self::ObservationUnavailable {
            message: error.to_string(),
        }
    }
    pub(crate) fn observation_store_error(error: crate::durable::ConversationStoreError) -> Self {
        use crate::durable::ConversationStoreError;
        let failure = match &error {
            ConversationStoreError::ObservationCutExpired => Self::ReadCutExpired,
            ConversationStoreError::ObservationCapacityExceeded => {
                Self::ObservationCapacityExceeded
            }
            ConversationStoreError::InvalidContentRange => Self::InvalidRange,
            ConversationStoreError::InvalidReference(_)
            | ConversationStoreError::RequestNotFound(_) => Self::ContentSourceUnavailable,
            _ => Self::ObservationUnavailable {
                message: "native durable observation source is unavailable".into(),
            },
        };
        drop(error);
        failure
    }
}

/// One Runtime Client event pushed on the observation stream.
///
/// The envelope carries the cursor the event was published at, so a client
/// resuming after a cursor always knows the exact stream position of every
/// observation. Notifications structurally carry no request id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuntimeClientProtocolEvent {
    /// The cursor this event was published at.
    pub cursor: RuntimeClientCursor,
    /// The typed external event payload.
    pub event: std::sync::Arc<RuntimeClientEvent>,
}

// Re-exported for use by the public protocol docs.
pub use crate::runtime_client::snapshot::{RuntimeClientAgent, RuntimeClientJob};

#[cfg(test)]
mod tests {
    use super::{
        RUNTIME_CLIENT_PROTOCOL_VERSION, RuntimeClientAgent, RuntimeClientCursor,
        RuntimeClientError, RuntimeClientProtocolEvent, RuntimeClientRequest,
        RuntimeClientResponse, RuntimeClientResult,
    };
    use chrono::{DateTime, Utc};

    use crate::message::content::TextBlock;
    use crate::message::types::UserContentBlock;
    use crate::runtime::identity::{AttemptId, ConversationId, InteractionId, ToolExecutionId};
    use crate::runtime::interaction::{ApprovalDecision, InteractionRef, InteractionResponse};

    #[test]
    fn t14_t18_native_observation_errors_keep_cut_source_and_range_distinct() {
        use crate::durable::ConversationStoreError;
        use rustx_durable::read_layout::ObservationReadError;
        assert_eq!(
            RuntimeClientError::observation_store_error(
                ConversationStoreError::ObservationCutExpired
            ),
            RuntimeClientError::ReadCutExpired,
        );
        assert_eq!(
            RuntimeClientError::observation_store_error(ConversationStoreError::InvalidReference(
                "missing retained source".into()
            )),
            RuntimeClientError::ContentSourceUnavailable,
        );
        let failure = RuntimeClientError::observation_store_error(ConversationStoreError::Storage(
            "large diagnostic".repeat(100_000),
        ));
        assert!(matches!(
            failure,
            RuntimeClientError::ObservationUnavailable { .. }
        ));
        assert!(serde_json::to_vec(&failure).unwrap().len() < 128);
        assert!(matches!(
            RuntimeClientError::observation_store_error(
                ConversationStoreError::InvalidContentRange
            ),
            RuntimeClientError::InvalidRange,
        ));
        assert_eq!(
            RuntimeClientError::observation_read_error(ObservationReadError::InvalidRequest(
                "range exceeds frontier"
            )),
            RuntimeClientError::InvalidRequest {
                message: "range exceeds frontier".into()
            },
        );
        assert_eq!(
            RuntimeClientError::observation_read_error(ObservationReadError::Unavailable(
                "layout read failed"
            )),
            RuntimeClientError::ObservationUnavailable {
                message: "layout read failed".into()
            },
        );
    }
    #[test]
    fn t14_t18_native_collection_failures_do_not_request_resync() {
        use crate::runtime::identity::ObservationCollectionReadError;
        assert_eq!(
            RuntimeClientError::observation_collection_error(
                ObservationCollectionReadError::CutExpired
            ),
            RuntimeClientError::ReadCutExpired
        );
        assert!(matches!(
            RuntimeClientError::observation_collection_error(
                ObservationCollectionReadError::Unavailable("source unavailable")
            ),
            RuntimeClientError::ObservationUnavailable { .. }
        ));
        assert!(matches!(
            RuntimeClientError::observation_collection_error(
                ObservationCollectionReadError::InvalidRequest("invalid range")
            ),
            RuntimeClientError::InvalidRequest { .. }
        ));
    }
    use crate::runtime_client::event::RuntimeClientEvent;

    /// Session catalog control is App Server's (#428). Complete v55 Session
    /// request, result and error shapes are unknown to strict decoding, so no
    /// Runtime Client peer can reach a Session control path.
    #[test]
    fn retired_session_catalog_wire_is_rejected() {
        use serde_json::json;
        let session = "ses_01900000-0000-7000-8000-000000000001";
        let node = "node_01900000-0000-7000-8000-000000000002";
        for request in [
            json!({"method": "session_list", "id": 1, "offset": 0, "limit": 8}),
            json!({"method": "session_get", "id": 1}),
            json!({"method": "session_tree_get", "id": 1, "node_offset": 0, "history_offset": 0, "limit": 8}),
            json!({"method": "session_name", "id": 1, "name": "A"}),
            json!({"method": "session_new", "id": 1}),
            json!({"method": "session_select", "id": 1, "session_id": session, "node_id": node}),
            json!({"method": "session_clone", "id": 1}),
            json!({"method": "session_fork", "id": 1, "surface_revision": 1, "message_id": "user-a"}),
            json!({"method": "session_tree_branch", "id": 1, "surface_revision": 1, "message_id": "user-a"}),
            json!({"method": "session_delete_preview", "id": 1, "session_id": session}),
            json!({"method": "session_delete", "id": 1, "session_id": session, "expected_target_revision": "a".repeat(64)}),
            json!({"method": "session_delete_recover", "id": 1, "session_id": session}),
        ] {
            assert!(
                serde_json::from_value::<RuntimeClientRequest>(request.clone()).is_err(),
                "{request}"
            );
        }
        for result in [
            json!({"type": "session_list", "sessions": [{"id": session, "updated_at": "2026-09-14T00:00:00Z", "active_node": node}]}),
            json!({"type": "session_deletion", "result": {"status": "deleted", "session_id": session}}),
        ] {
            assert!(
                serde_json::from_value::<RuntimeClientResult>(result.clone()).is_err(),
                "{result}"
            );
        }
        for error in [
            json!({"type": "session_failure", "message": "m"}),
            json!({"type": "session_restart_required", "message": "m"}),
        ] {
            assert!(
                serde_json::from_value::<RuntimeClientError>(error.clone()).is_err(),
                "{error}"
            );
        }
    }

    /// The Runtime Client protocol version is independent from internal
    /// event representation: representing or changing a protocol version
    /// never implies anything about internal event types.
    #[test]
    fn protocol_version_is_independent_from_internal_event_types() {
        assert_eq!(RUNTIME_CLIENT_PROTOCOL_VERSION, 98);
        // Structural independence: no Runtime Client protocol type carries
        // a `schema_version` field, and serialized requests never embed it.
        let request = RuntimeClientRequest::Initialize {
            id: super::RequestId::new(1),
            protocol_version: RUNTIME_CLIENT_PROTOCOL_VERSION,
        };
        let value = serde_json::to_value(request).expect("serialize request");
        assert!(value.get("schema_version").is_none());
        assert!(value.get("event_schema_version").is_none());
    }

    /// The Runtime Client subagent projection carries the complete closed
    /// lifecycle vocabulary on the wire, including the unknown-outcome
    /// `Interrupted` terminal state, plus the Issue #178 observation-plane
    /// fields and the Issue #187 logical/physical workspace projection.
    #[test]
    fn interrupted_subagent_projection_serializes_as_the_current_wire_state() {
        let subagent = RuntimeClientAgent {
            deferred_fields: Vec::new(),
            title: "Explore task".to_owned(),
            activation_id: crate::runtime::identity::SubagentId::new("subagent-1"),
            current_activation: None,
            activation_state: crate::runtime::subagent::SubagentState::Interrupted,
            agent_id: crate::runtime::identity::AgentId::new("agent-child"),
            parent_agent_id: crate::runtime::identity::AgentId::new("agent-parent"),
            child_conversation_id: ConversationId::new("conv_15cf935a-5ce7-72bc-89a4-dbf96abf5352"),
            agent: "conformance".to_owned(),
            definition_digest: "sha256:definition".to_owned(),
            profile_digest: "sha256:profile".to_owned(),
            state: crate::runtime::subagent::AgentState::Inactive,
            detail: Some("child outcome unknown".to_owned()),
            observation: crate::runtime::subagent::SubagentObservation::default(),
            execution_profile: None,
            started_at: DateTime::parse_from_rfc3339("2026-09-02T10:00:00Z")
                .expect("timestamp")
                .with_timezone(&Utc),
            workspace: std::path::PathBuf::from("/workspace/project"),
        };

        let value = serde_json::to_value(&subagent).expect("serialize subagent projection");
        assert_eq!(value["state"], "inactive");
        assert_eq!(value["activation_state"], "interrupted");
        assert_eq!(value["agent"], "conformance");
        assert_eq!(value["definition_digest"], "sha256:definition");
        assert_eq!(value["observation"]["revision"], 0);
        assert_eq!(
            value["observation"]["activity"]["type"],
            "awaiting_activity"
        );
        assert_eq!(value["started_at"], "2026-09-02T10:00:00Z");
        let decoded: RuntimeClientAgent =
            serde_json::from_value(value).expect("deserialize subagent projection");
        assert_eq!(decoded, subagent);
    }

    /// Requests serialize deterministically with their method discriminator
    /// and round-trip exactly.
    #[test]
    fn requests_round_trip_deterministically() {
        let request = RuntimeClientRequest::Initialize {
            id: super::RequestId::new(7),
            protocol_version: RUNTIME_CLIENT_PROTOCOL_VERSION,
        };
        let first = serde_json::to_string(&request).expect("serialize");
        let second = serde_json::to_string(&request).expect("serialize again");
        assert_eq!(first, second);
        let value: serde_json::Value = serde_json::from_str(&first).expect("parse");
        assert_eq!(value["method"], "initialize");
        assert_eq!(value["id"], 7);
        let decoded: RuntimeClientRequest =
            serde_json::from_str(&first).expect("deserialize request");
        assert_eq!(decoded, request);

        let request = RuntimeClientRequest::SubmitInbound {
            id: super::RequestId::new(9),
            content: vec![UserContentBlock::Text(TextBlock {
                text: "hello".to_owned(),
            })],
        };
        let value = serde_json::to_value(&request).expect("serialize");
        assert_eq!(value["method"], "submit_inbound");
        let decoded: RuntimeClientRequest =
            serde_json::from_value(value).expect("deserialize request");
        assert_eq!(decoded, request);
    }

    /// The interaction response is a typed decision only: its wire shape has
    /// no field through which a client could replace the resolved tool
    /// arguments.
    #[test]
    fn interaction_response_request_round_trips_without_replacement_arguments() {
        let request = RuntimeClientRequest::InteractionRespond {
            id: super::RequestId::new(11),
            interaction: InteractionRef::new(
                ConversationId::new("conv_413055e0-cb3a-7c6d-89b6-b446a98e0ad1"),
                InteractionId::new("attempt-1-interaction-1"),
            ),
            response: InteractionResponse::Approval {
                decision: ApprovalDecision::Deny {
                    reason: "human denied".to_owned(),
                },
            },
        };
        let value = serde_json::to_value(&request).expect("serialize request");
        assert_eq!(value["method"], "interaction_respond");
        assert_eq!(
            value["interaction"]["conversation_id"],
            "conv_413055e0-cb3a-7c6d-89b6-b446a98e0ad1"
        );
        assert_eq!(
            value["interaction"]["interaction_id"],
            "attempt-1-interaction-1"
        );
        assert_eq!(value["response"]["type"], "approval");
        assert!(value["response"].get("arguments").is_none());
        let decoded: RuntimeClientRequest =
            serde_json::from_value(value).expect("deserialize request");
        assert_eq!(decoded, request);
    }

    /// Unknown methods and unknown request fields are rejected explicitly.
    #[test]
    fn unknown_methods_and_fields_are_rejected() {
        let unknown_method = r#"{"method": "future_method", "id": 1}"#;
        assert!(serde_json::from_str::<RuntimeClientRequest>(unknown_method).is_err());
        let interaction_publish =
            r#"{"method": "interaction_publish", "id": 1, "conversation_id": "forged"}"#;
        assert!(
            serde_json::from_str::<RuntimeClientRequest>(interaction_publish).is_err(),
            "Runtime Client exposes response control only; publication is runtime-owned"
        );
        let unknown_field = r#"{"method": "checkpoint_get", "id": 1, "extra": true}"#;
        assert!(serde_json::from_str::<RuntimeClientRequest>(unknown_field).is_err());
    }

    /// Responses echo the request id and carry exactly one of result/error.
    #[test]
    fn responses_correlate_request_ids() {
        let response = RuntimeClientResponse {
            id: super::RequestId::new(42),
            result: Some(RuntimeClientResult::Detached),
            error: None,
        };
        let value = serde_json::to_value(&response).expect("serialize");
        assert_eq!(value["id"], 42);
        assert!(value.get("error").is_none());
        let decoded: RuntimeClientResponse = serde_json::from_value(value).expect("deserialize");
        assert_eq!(decoded, response);
    }

    /// Notifications structurally carry no request id: an event envelope
    /// serializes as cursor + typed payload only.
    #[test]
    fn notifications_never_fabricate_request_ids() {
        let notification = RuntimeClientProtocolEvent {
            cursor: RuntimeClientCursor::new(5),
            event: RuntimeClientEvent::AttemptStarted {
                attempt_id: AttemptId::new("attempt-1"),
                model: Some(Box::new(attempt_model_view("acme/model-a"))),
                execution_settings: None,
            }
            .into(),
        };
        let value = serde_json::to_value(&notification).expect("serialize");
        assert!(value.get("id").is_none());
        assert_eq!(value["cursor"], 5);
        assert_eq!(value["event"]["type"], "attempt_started");
        let decoded: RuntimeClientProtocolEvent =
            serde_json::from_value(value).expect("deserialize");
        assert_eq!(decoded, notification);
    }

    /// `attempt_started` is self-contained: the frozen attempt model travels
    /// with the event, so a continuously subscribed client never has to
    /// infer the active attempt's model or take a second snapshot.
    #[test]
    fn attempt_started_carries_the_frozen_attempt_model() {
        let event = RuntimeClientEvent::AttemptStarted {
            attempt_id: AttemptId::new("attempt-a"),
            model: Some(Box::new(attempt_model_view("acme/model-a"))),
            execution_settings: None,
        };
        let value = serde_json::to_value(&event).expect("serialize");
        assert_eq!(value["type"], "attempt_started");
        assert_eq!(value["model"]["primary"]["model"], "acme/model-a");
        assert_eq!(value["model"]["summary"]["mode"], "session");
        let decoded: RuntimeClientEvent = serde_json::from_value(value).expect("deserialize");
        assert_eq!(decoded, event);
    }

    /// The redacted attempt model view of one model reference.
    fn attempt_model_view(reference: &str) -> crate::model::session::AttemptModelView {
        use crate::model::catalog::{ModelCapabilities, ModelRef};
        use crate::model::invocation::{ModelInvocationView, RequestParams};
        use crate::model::session::{AttemptModelView, AuxiliaryModelView};
        use crate::model::types::ModelProtocol;

        let capabilities = ModelCapabilities::text_only();
        let primary = ModelInvocationView {
            model: ModelRef::parse(reference).expect("a valid model reference"),
            protocol: ModelProtocol::OpenAiChatCompletions,
            context_window: 128_000,
            model_max_output_tokens: 4096,
            max_output_tokens: 4096,
            profile: None,
            request_params: RequestParams::new(),
            capabilities: capabilities.clone(),
            declared_capabilities: capabilities,
        };
        AttemptModelView {
            summary: AuxiliaryModelView::Session {
                effective: Box::new(primary.clone()),
            },
            primary,
        }
    }

    /// Typed errors carry structured categories, never free-form strings
    /// only, and round-trip exactly.
    #[test]
    fn typed_errors_round_trip() {
        let cases = [
            RuntimeClientError::UnsupportedProtocolVersion {
                supported: 6,
                requested: 10,
            },
            RuntimeClientError::NoCurrentAttempt,
            RuntimeClientError::InteractionNotPending {
                interaction: InteractionRef::new(
                    ConversationId::new("conv_413055e0-cb3a-7c6d-89b6-b446a98e0ad1"),
                    InteractionId::new("attempt-1-interaction-1"),
                ),
            },
            RuntimeClientError::InteractionInvalidResponse {
                message: "bounded".to_owned(),
            },
            RuntimeClientError::UnknownBackgroundExecution {
                execution_id: ToolExecutionId::new("exec_215a03ee-2332-70b6-8e2d-634da8066f98"),
            },
            RuntimeClientError::ResyncRequired {
                after_cursor: RuntimeClientCursor::new(3),
                earliest_serviceable: RuntimeClientCursor::new(100),
            },
            RuntimeClientError::RuntimeShutdown,
        ];
        for error in cases {
            let value = serde_json::to_value(&error).expect("serialize");
            let decoded: RuntimeClientError = serde_json::from_value(value).expect("deserialize");
            assert_eq!(decoded, error);
        }
    }

    /// The cursor is a distinct newtype: it is not `u64`, not the mailbox
    /// `InboundSequence`, and not the internal event sequence.
    #[test]
    fn cursor_is_a_distinct_domain() {
        let cursor = RuntimeClientCursor::new(7);
        assert_eq!(cursor.get(), 7);
        assert_eq!(cursor.to_string(), "7");
        let value = serde_json::to_value(cursor).expect("serialize");
        assert_eq!(value, serde_json::json!(7));
    }
}

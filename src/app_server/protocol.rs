//! Request identities correlate responses on a connection. They carry no
//! execution identity, persistence, or exactly-once guarantee.

use serde::{Deserialize, Serialize};

use crate::local_runtime::session::{SessionId, SessionNodeId, SessionPersistentState};
use crate::runtime::identity::{ConversationId, MessageId};
use crate::session_view::types::{AttachmentId, ViewCursor};
use rustx_events::runtime::interaction::InteractionRef;

mod job_timeout {
    use rustx_execution_protocol::Seconds;
    use serde::{Deserialize, Serialize};

    #[expect(clippy::ref_option, reason = "Serde borrows the entire field")]
    pub(super) fn serialize<S: serde::Serializer>(
        value: &Option<Seconds>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value
            .map(|seconds| seconds.to_string())
            .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Seconds>, D::Error> {
        Option::<String>::deserialize(deserializer)?
            .map(|value| {
                value
                    .parse()
                    .map_err(|error| serde::de::Error::custom(format!("timeout_seconds: {error}")))
            })
            .transpose()
    }
}

/// Independent of crate, journal, manifest and local stdio protocol versions.
/// One version identifies the complete mandatory method vocabulary. No compatibility mode.
pub const APP_SERVER_PROTOCOL_VERSION: u16 = 110;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum JsonRpcVersion {
    #[serde(rename = "2.0")]
    V2,
}

/// Integer request IDs use the JavaScript safe-integer range at admission.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(untagged)]
#[schemars(rename = "AppServerRequestId")]
pub enum RequestId {
    String(String),
    Integer(i64),
}

struct IdentityBudget(usize);
impl std::io::Write for IdentityBudget {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| std::io::Error::other("request identity exceeds limit"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl RequestId {
    /// Validate the re-encoded identity, including JSON escaping, before admission.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        if matches!(self, Self::String(value) if value.len() > 254) {
            return false;
        }
        if matches!(self, Self::Integer(n) if !(-9_007_199_254_740_991..=9_007_199_254_740_991).contains(n))
        {
            return false;
        }
        serde_json::to_writer(IdentityBudget(256), self).is_ok()
    }
    /// Native correlation identities have the same encoded String budget.
    #[must_use]
    pub fn is_valid_string(value: &str) -> bool {
        value.len() <= 254 && serde_json::to_writer(IdentityBudget(256), value).is_ok()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientIdentity {
    pub name: String,
    pub version: String,
}

/// Rendering hints never confer execution or interaction authority.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PresentationCapabilities {
    pub images: bool,
    pub questionnaires: bool,
    pub reviews: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InitializeParams {
    pub protocol_version: u16,
    pub client: ClientIdentity,
    pub presentation: PresentationCapabilities,
}

pub use crate::local_runtime::session::SessionInputTarget;

impl AttachmentTarget {
    #[must_use]
    pub fn input_target(&self) -> SessionInputTarget {
        SessionInputTarget {
            session_id: self.session_id.clone(),
            node_id: self.node_id.clone(),
            conversation_id: self.conversation_id.clone(),
        }
    }
}

/// Every attached operation addresses all routing domains explicitly.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttachmentTarget {
    pub node_id: SessionNodeId,
    pub session_id: SessionId,
    pub conversation_id: ConversationId,
    pub runtime_incarnation: crate::local_runtime::session_runtime_manager::RuntimeIncarnationId,
    pub attachment_id: AttachmentId,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct Request {
    pub jsonrpc: JsonRpcVersion,
    pub id: RequestId,
    #[serde(flatten)]
    pub call: Method,
}

pub use crate::local_runtime::session::uploads::UserInputBlock;

/// Ordered Hosted declarations, identified by a digest of their JSON records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HostCatalog {
    pub count: usize,
    pub revision: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum DynamicTools {
    Inline(Vec<crate::tools::host::HostToolDefinition>),
    Staged(HostCatalog),
}

impl From<Vec<crate::tools::host::HostToolDefinition>> for DynamicTools {
    fn from(tools: Vec<crate::tools::host::HostToolDefinition>) -> Self {
        Self::Inline(tools)
    }
}

impl Default for DynamicTools {
    fn default() -> Self {
        Self::Inline(Vec::new())
    }
}

/// A connection holds one upload. It expires after 60 seconds of inactivity.
/// Creation or replacement consumes the ID once, including on validation failure.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ResourceUpload {
    /// Declare the exact UTF-8 JSON length and lowercase SHA-256 digest.
    Begin {
        #[schemars(range(min = 1, max = 9_007_199_254_740_991_u64))]
        byte_length: u64,
        sha256: String,
    },
    /// Append up to 65536 UTF-8 bytes at the next byte offset.
    Chunk {
        upload_id: String,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        data: String,
    },
    Cancel {
        upload_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionSearchMessagesParams {
    pub query: String,
    #[serde(default)]
    pub include_tools: bool,
    pub limit: Option<usize>,
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessageSearchHighlight {
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessageSearchHit {
    pub session_id: SessionId,
    pub source_conversation_id: ConversationId,
    pub message_id: MessageId,
    pub ordinal: u64,
    pub node_id: SessionNodeId,
    pub conversation_id: ConversationId,
    pub anchor_message_id: MessageId,
    pub tool_occurrence: Option<u32>,
    pub role: crate::runtime::recall::SearchMessageRole,
    pub timestamp: i64,
    pub title: String,
    pub workspace: String,
    pub snippet: String,
    pub highlights: Vec<MessageSearchHighlight>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionSearchMessagesResult {
    pub hits: Vec<MessageSearchHit>,
    pub next_cursor: Option<String>,
    pub indexing: bool,
}

/// A single public method space, with no nested session view envelope.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "method", content = "params", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)]
pub enum Method {
    #[serde(rename = "mcp/catalog")]
    McpCatalog {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        /// Exact Session for Client Workspace reads and stdio.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution_session: Option<crate::local_runtime::session::SessionId>,
        id: crate::runtime::identity::McpServerId,
        expected_revision: String,
        kind: crate::tools::mcp::catalog::CatalogKind,
    },
    #[serde(rename = "skills/list")]
    SkillsList {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        /// Exact Session for a live Workspace projection.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution_session: Option<crate::local_runtime::session::SessionId>,
        offset: usize,
        limit: usize,
        expected_revision: Option<String>,
    },
    #[serde(rename = "skills/read")]
    SkillsRead {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        /// Exact Session for a live Workspace projection.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution_session: Option<crate::local_runtime::session::SessionId>,
        name: String,
        kind: crate::local_runtime::skill_management::SkillContentKind,
        offset: u64,
        max_bytes: usize,
        expected_revision: Option<String>,
    },
    #[serde(rename = "command/exec")]
    CommandExec(super::command::ExecParams),
    #[serde(rename = "command/exec/write")]
    CommandWrite(super::command::WriteParams),
    #[serde(rename = "command/exec/resize")]
    CommandResize {
        #[serde(rename = "processId")]
        process_id: String,
        size: super::command::TerminalSize,
    },
    #[serde(rename = "command/exec/terminate")]
    CommandTerminate {
        #[serde(rename = "processId")]
        process_id: String,
    },
    #[serde(rename = "fs/readFile")]
    FsReadFile {
        #[serde(rename = "sessionId")]
        session_id: SessionId,
        path: String,
        offset: u64,
        #[serde(rename = "maxBytes")]
        #[schemars(range(min = 1, max = 65536))]
        max_bytes: usize,
        #[serde(rename = "expectedRevision")]
        expected_revision: Option<String>,
    },
    #[serde(rename = "fs/readToolFile")]
    FsReadToolFile {
        target: AttachmentTarget,
        agent_id: Option<crate::runtime::identity::AgentId>,
        occurrence: crate::observation::tool::ViewToolOccurrence,
        #[schemars(range(min = 1))]
        child_sequence: Option<u32>,
        path: String,
        #[serde(default, rename = "officePdf")]
        office_pdf: bool,
        offset: u64,
        #[serde(rename = "maxBytes")]
        #[schemars(range(min = 1, max = 720_896))]
        max_bytes: usize,
        #[serde(rename = "expectedRevision")]
        expected_revision: Option<String>,
    },
    #[serde(rename = "fs/writeFile")]
    FsWriteFile {
        #[serde(rename = "sessionId")]
        session_id: SessionId,
        path: String,
        #[serde(rename = "dataBase64")]
        data_base64: String,
        #[serde(rename = "expectedRevision")]
        expected_revision: Option<String>,
    },
    #[serde(rename = "fs/readDirectory")]
    FsReadDirectory {
        #[serde(rename = "sessionId")]
        session_id: SessionId,
        path: String,
        offset: usize,
        #[schemars(range(min = 1, max = 128))]
        limit: usize,
        #[serde(rename = "expectedRevision")]
        expected_revision: Option<String>,
    },
    #[serde(rename = "fs/getMetadata")]
    FsGetMetadata {
        #[serde(rename = "sessionId")]
        session_id: SessionId,
        path: String,
    },
    #[serde(rename = "fs/createDirectory")]
    FsCreateDirectory {
        #[serde(rename = "sessionId")]
        session_id: SessionId,
        path: String,
        recursive: bool,
    },
    #[serde(rename = "fs/remove")]
    FsRemove {
        #[serde(rename = "sessionId")]
        session_id: SessionId,
        path: String,
        recursive: bool,
        force: bool,
    },
    #[serde(rename = "fs/move")]
    FsMove {
        #[serde(rename = "sessionId")]
        session_id: SessionId,
        #[serde(rename = "sourcePath")]
        source_path: String,
        #[serde(rename = "destinationPath")]
        destination_path: String,
    },
    #[serde(rename = "fs/copy")]
    FsCopy {
        #[serde(rename = "sessionId")]
        session_id: SessionId,
        #[serde(rename = "sourcePath")]
        source_path: String,
        #[serde(rename = "destinationPath")]
        destination_path: String,
        recursive: bool,
    },
    #[serde(rename = "fs/watch")]
    FsWatch {
        #[serde(rename = "sessionId")]
        session_id: SessionId,
        #[serde(rename = "watchId")]
        watch_id: String,
        path: String,
    },
    #[serde(rename = "fs/unwatch")]
    FsUnwatch {
        #[serde(rename = "watchId")]
        watch_id: String,
    },

    #[serde(rename = "thread/tools/stage")]
    ThreadToolsStage {
        previous: Option<HostCatalog>,
        count: usize,
        definitions: Vec<crate::tools::host::HostToolDefinition>,
    },
    #[serde(rename = "thread/tools/abort")]
    ThreadToolsAbort { catalog: HostCatalog },
    #[serde(rename = "thread/tools/provide")]
    ThreadToolsProvide {
        #[serde(rename = "threadId")]
        thread_id: ConversationId,
        #[serde(rename = "runtimeIncarnation")]
        runtime_incarnation: crate::local_runtime::session_runtime_manager::RuntimeIncarnationId,
        enabled: bool,
    },
    #[serde(rename = "thread/tools/read")]
    ThreadToolsRead {
        #[serde(rename = "threadId")]
        thread_id: ConversationId,
        catalog: HostCatalog,
        offset: usize,
    },
    #[serde(rename = "thread/read")]
    ThreadRead {
        #[serde(rename = "threadId")]
        thread_id: ConversationId,
    },
    #[serde(rename = "thread/status/read")]
    ThreadStatusRead {
        #[serde(rename = "threadIds")]
        thread_ids: Vec<ConversationId>,
    },
    #[serde(rename = "thread/loaded/list")]
    ThreadLoadedList { offset: usize, limit: usize },
    #[serde(rename = "thread/list")]
    ThreadList {
        offset: usize,
        limit: usize,
        archived: bool,
    },
    #[serde(rename = "thread/name/set")]
    ThreadName {
        #[serde(rename = "threadId")]
        thread_id: ConversationId,
        name: Option<String>,
    },
    #[serde(rename = "thread/archive")]
    ThreadArchive {
        #[serde(rename = "threadId")]
        thread_id: ConversationId,
    },
    #[serde(rename = "thread/unarchive")]
    ThreadUnarchive {
        #[serde(rename = "threadId")]
        thread_id: ConversationId,
    },
    #[serde(rename = "auxiliary/classify")]
    AuxiliaryClassify {
        target: AttachmentTarget,
        submission: crate::runtime::auxiliary::submission::ClassificationSubmission,
    },
    #[serde(rename = "auxiliary/btw")]
    AuxiliaryBtw {
        target: AttachmentTarget,
        submission: crate::runtime::auxiliary::submission::BtwSubmission,
    },
    #[serde(rename = "auxiliary/status")]
    AuxiliaryStatus {
        target: AttachmentTarget,
        call_id: crate::runtime::identity::AuxiliaryCallId,
    },
    #[serde(rename = "auxiliary/result")]
    AuxiliaryResult {
        target: AttachmentTarget,
        call_id: crate::runtime::identity::AuxiliaryCallId,
        /// Zero for inline results and the first temporary answer page.
        page: u32,
    },
    #[serde(rename = "auxiliary/cancel")]
    AuxiliaryCancel {
        target: AttachmentTarget,
        call_id: crate::runtime::identity::AuxiliaryCallId,
    },
    #[serde(rename = "auxiliary/discard")]
    AuxiliaryDiscard {
        target: AttachmentTarget,
        call_id: crate::runtime::identity::AuxiliaryCallId,
    },
    #[serde(rename = "auxiliary/submissionLookup")]
    AuxiliarySubmissionLookup {
        target: AttachmentTarget,
        correlation: crate::runtime::auxiliary::submission::CorrelationId,
        #[serde(default)]
        scope: Option<rustx_model::auxiliary::AuxiliaryAttribution>,
    },

    #[serde(rename = "agent/artifactRead")]
    AgentArtifactRead {
        target: AttachmentTarget,
        agent_id: crate::runtime::identity::AgentId,
        artifact_id: crate::runtime::identity::ArtifactId,
        #[serde(skip_serializing_if = "Option::is_none")]
        continuation: Option<ArtifactContinuation>,
    },
    #[serde(rename = "agent/deliveryRead")]
    AgentDeliveryRead {
        target: AttachmentTarget,
        agent_id: crate::runtime::identity::AgentId,
        locator: rustx_observation::content::CanonicalContentLocator,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        delivery_index: usize,
    },
    #[serde(rename = "agent/deliveryLocate")]
    AgentDeliveryLocate {
        target: AttachmentTarget,
        agent_id: crate::runtime::identity::AgentId,
        locator: rustx_observation::content::CanonicalContentLocator,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        delivery_index: usize,
    },
    #[serde(rename = "artifact/read")]
    ArtifactRead {
        target: AttachmentTarget,
        artifact_id: crate::runtime::identity::ArtifactId,
        #[serde(skip_serializing_if = "Option::is_none")]
        continuation: Option<ArtifactContinuation>,
    },
    /// One independently authorized delivery page. Compare the source version across reads.
    #[serde(rename = "delivery/range")]
    DeliveryRange {
        target: AttachmentTarget,
        agent_id: Option<crate::runtime::identity::AgentId>,
        locator: rustx_observation::content::CanonicalContentLocator,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        delivery_index: usize,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 65536))]
        length: usize,
    },
    /// Original bytes (at most 512 KiB) of one committed `present` delivery.
    ///
    /// Every authenticated, initialized ordinary client has the same API
    /// eligibility. The exact attachment must belong to this connection;
    /// native resource, provenance and descriptor checks still apply.
    #[serde(rename = "delivery/read")]
    DeliveryRead {
        target: AttachmentTarget,
        locator: rustx_observation::content::CanonicalContentLocator,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        delivery_index: usize,
    },
    /// The verified absolute native path and current leaf identity of one
    /// committed delivery, under the same authority as `delivery/read`.
    /// Transfers no bytes. Only a client that demonstrably shares the
    /// server's filesystem may interpret the path locally.
    #[serde(rename = "delivery/locate")]
    DeliveryLocate {
        target: AttachmentTarget,
        locator: rustx_observation::content::CanonicalContentLocator,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        delivery_index: usize,
    },
    /// Cancels this connection's own in-flight delivery operation, including
    /// auxiliary status/result/lookup reads, with exactly this request id.
    ///
    /// `accepted: true` means the cancellation won before that request's
    /// publication commit: its one response is `delivery_cancelled`, sent
    /// after its native work has physically settled. `false` means no such
    /// request is running on this connection (unknown id, or its response
    /// was already committed); its response stands as produced. Other
    /// requests and connections are never affected.
    #[serde(rename = "delivery/cancel")]
    DeliveryCancel { request_id: RequestId },
    #[serde(rename = "session/uploadPrepare")]
    SessionUploadPrepare {
        target: AttachmentTarget,
        operation_id: String,
        /// One file per wire operation keeps committed receipts recoverable within a record.
        #[schemars(length(min = 1, max = 1))]
        files: Vec<crate::local_runtime::session::uploads::UploadMetadata>,
    },
    #[serde(rename = "session/uploadStatus")]
    SessionUploadStatus {
        target: AttachmentTarget,
        operation_id: String,
    },
    #[serde(rename = "session/switchNode")]
    SessionSwitchNode {
        target: AttachmentTarget,
        node_id: SessionNodeId,
    },
    #[serde(rename = "session/projections")]
    Projections {
        target: AttachmentTarget,
        after: rustx_model::context::checkpoint::ProjectionActivationId,
        limit: usize,
    },
    #[serde(rename = "session/trace")]
    Trace {
        target: AttachmentTarget,
        #[serde(default)]
        #[schemars(length(max = 128))]
        records: Vec<crate::observation::trace::TraceCursor>,
        before: Option<crate::observation::trace::TraceCursor>,
        limit: usize,
    },
    /// Wait for new transient inspection data on this runtime instance.
    #[serde(rename = "session/traceLive")]
    TraceLive {
        target: AttachmentTarget,
        request_id: Option<crate::runtime::identity::RequestId>,
        tool: Option<crate::observation::tool::ViewToolOccurrence>,
        after: Option<u64>,
    },
    /// Heavy inspection detail for one exact Trace record identity.
    ///
    /// Separated from `session/trace` so a page of summaries stays cheap:
    /// request contexts, Tool schemas and Tool results are fetched only for
    /// the record a reader selected. Like every Trace read it mutates
    /// nothing and advances no cursor.
    #[serde(rename = "session/traceDetail")]
    TraceDetail {
        target: AttachmentTarget,
        #[schemars(length(max = 256))]
        record_id: String,
    },
    /// Indexed read-only navigation to an exact admitted Workflow run.
    #[serde(rename = "session/traceLocateWorkflow")]
    TraceLocateWorkflow {
        target: AttachmentTarget,
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
    },
    #[serde(rename = "session/traceLocateTool")]
    TraceLocateTool {
        target: AttachmentTarget,
        locator: crate::session_view::trace::TraceToolLocator,
    },
    #[serde(rename = "session/turns")]
    ConversationTurns {
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
        /// Absent selects the newest native outline page.
        offset: Option<usize>,
        #[schemars(range(min = 1, max = 64))]
        limit: usize,
    },
    #[serde(rename = "session/model")]
    ModelGet { target: AttachmentTarget },
    #[serde(rename = "session/models")]
    ModelCatalog { target: AttachmentTarget },
    #[serde(rename = "session/setModel")]
    ModelSet {
        target: AttachmentTarget,
        config: Box<crate::model::session::SessionModelConfig>,
        /// Explicitly recover an unchanged auxiliary selection whose model is unavailable.
        /// Ordinary primary-model or profile edits must omit this opt-in.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recover_unavailable_auxiliary: Option<bool>,
    },
    /// Choose catalog defaults by finite native ordinals, even when names are deferred.
    #[serde(rename = "session/selectModel")]
    ModelSelect {
        target: AttachmentTarget,
        choice: crate::model::session::CatalogModelSelection,
    },
    #[serde(rename = "resources/read")]
    Capability { target: AttachmentTarget },
    #[serde(rename = "context/compact")]
    CompactContext {
        target: AttachmentTarget,
        request_id: crate::runtime::identity::ManualCompactionRequestId,
        /// Optional focus hints; the native owner bounds their UTF-8 bytes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instructions: Option<String>,
    },
    /// Durable exact-node controls. These do not acquire a runtime attachment.
    #[serde(rename = "workflow/scheduled/getRecovery")]
    WorkflowScheduledRecovery {
        session_id: SessionId,
        node_id: SessionNodeId,
        start_id:
            rustx_transcript::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId,
        after_effect_ordinal: u64,
        #[schemars(range(min = 1, max = 100))]
        limit: u32,
    },
    #[serde(rename = "workflow/scheduled/cancel")]
    WorkflowScheduledCancel {
        session_id: SessionId,
        node_id: SessionNodeId,
        start_id:
            rustx_transcript::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId,
    },
    #[serde(rename = "workflow/scheduled/reconcile")]
    WorkflowScheduledReconcile {
        session_id: SessionId,
        node_id: SessionNodeId,
        start_id:
            rustx_transcript::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId,
        after_effect_ordinal: u64,
        #[schemars(range(min = 1, max = 100))]
        limit: u32,
    },
    #[serde(rename = "schedule/catalog")]
    ScheduleCatalog {
        session_id: Option<SessionId>,
        after: Option<crate::local_runtime::session_runtime_manager::ScheduleCatalogCursor>,
        #[schemars(range(min = 1))]
        limit: u32,
        query: Option<String>,
    },
    /// Read one zero-based 64 KiB page of a frozen prompt at this exact revision.
    #[serde(rename = "schedule/promptPage")]
    SchedulePromptPage {
        id: crate::scheduler::ScheduleId,
        revision: u64,
        ordinal: u32,
    },
    #[serde(rename = "schedule/list")]
    ScheduleList {
        session_id: SessionId,
        node_id: SessionNodeId,
        offset: u64,
        #[schemars(range(min = 1))]
        limit: u32,
    },
    #[serde(rename = "schedule/get")]
    ScheduleGet {
        session_id: SessionId,
        node_id: SessionNodeId,
        id: crate::scheduler::ScheduleId,
    },
    #[serde(rename = "schedule/command")]
    ScheduleCommand {
        session_id: SessionId,
        node_id: SessionNodeId,
        command: crate::scheduler::ScheduleCommand,
    },
    #[serde(rename = "goal/control")]
    Goal {
        target: AttachmentTarget,
        control: rustx_events::goal_lifecycle::GoalControl,
    },
    #[serde(rename = "job/supervised")]
    SupervisedJobs {
        target: AttachmentTarget,
        #[serde(default)]
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: usize,
    },
    #[serde(rename = "job/output")]
    JobOutput {
        target: AttachmentTarget,
        job_id: crate::runtime::identity::JobId,
        #[serde(default)]
        wait: bool,
        #[serde(default, with = "job_timeout")]
        #[schemars(with = "Option<String>", regex(pattern = super::wire::SECONDS_PATTERN))]
        timeout_seconds: Option<rustx_execution_protocol::Seconds>,
    },
    /// Await physical settlement. The control lane's job/cancel only records intent.
    #[serde(rename = "job/kill")]
    JobKill {
        target: AttachmentTarget,
        job_id: crate::runtime::identity::JobId,
        reason: Option<String>,
    },
    #[serde(rename = "job/status")]
    JobStatus {
        target: AttachmentTarget,
        job_id: crate::runtime::identity::ToolExecutionId,
    },
    #[serde(rename = "job/list")]
    JobList {
        target: AttachmentTarget,
        #[serde(default)]
        active_only: bool,
        cursor: Option<String>,
    },
    #[serde(rename = "job/wait")]
    JobWait {
        target: AttachmentTarget,
        job_id: crate::runtime::identity::ToolExecutionId,
    },
    #[serde(rename = "job/cancel")]
    JobCancel {
        target: AttachmentTarget,
        job_id: crate::runtime::identity::ToolExecutionId,
    },
    #[serde(rename = "agent/answer")]
    AgentAnswer {
        target: AttachmentTarget,
        agent_id: crate::runtime::identity::AgentId,
        activation_id: crate::runtime::identity::SubagentId,
    },
    #[serde(rename = "agent/status")]
    AgentStatus {
        target: AttachmentTarget,
        agent_id: crate::runtime::identity::AgentId,
    },
    #[serde(rename = "agent/list")]
    AgentList { target: AttachmentTarget },
    #[serde(rename = "agent/observeCancel")]
    AgentObserveCancel { request_id: RequestId },
    #[serde(rename = "agent/observe")]
    AgentObserve {
        target: AttachmentTarget,
        agent_id: crate::runtime::identity::AgentId,
        after: Option<crate::session_view::agent_observation::AgentObservationCursor>,
    },
    #[serde(rename = "agent/statistics")]
    AgentStatistics {
        target: AttachmentTarget,
        agent_id: crate::runtime::identity::AgentId,
    },
    #[serde(rename = "agent/sendMessage")]
    AgentSendMessage {
        attachments: Vec<crate::local_runtime::session::uploads::UploadReceipt>,
        target: AttachmentTarget,
        agent_id: crate::runtime::identity::AgentId,
        message: String,
    },
    #[serde(rename = "agent/wait")]
    AgentWait {
        target: AttachmentTarget,
        agent_id: crate::runtime::identity::AgentId,
    },
    #[serde(rename = "agent/interrupt")]
    AgentInterrupt {
        target: AttachmentTarget,
        agent_id: crate::runtime::identity::AgentId,
    },
    /// Independent child-owned Trace read domain; no parent records are used.
    #[serde(rename = "agent/trace")]
    AgentTrace {
        target: AttachmentTarget,
        agent_id: crate::runtime::identity::AgentId,
        before: Option<crate::observation::trace::TraceCursor>,
        limit: usize,
        #[serde(default)]
        #[schemars(length(max = 8))]
        records: Vec<crate::observation::trace::TraceCursor>,
    },
    #[serde(rename = "agent/traceDetail")]
    AgentTraceDetail {
        target: AttachmentTarget,
        agent_id: crate::runtime::identity::AgentId,
        record_id: String,
    },
    #[serde(rename = "agent/traceLocateWorkflow")]
    AgentTraceLocateWorkflow {
        target: AttachmentTarget,
        agent_id: crate::runtime::identity::AgentId,
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
    },
    #[serde(rename = "agent/traceLocateTool")]
    AgentTraceLocateTool {
        target: AttachmentTarget,
        agent_id: crate::runtime::identity::AgentId,
        locator: crate::session_view::trace::TraceToolLocator,
    },
    /// Read the exact child's bounded canonical history; never accepts a child path.
    #[serde(rename = "agent/transcript")]
    AgentTranscript {
        target: AttachmentTarget,
        agent_id: crate::runtime::identity::AgentId,
        at: rustx_session::reading::ConversationWindowAt,
        #[schemars(range(min = 1, max = 32))]
        limit: usize,
    },
    /// All turns across the Agent's activations, in native start order.
    #[serde(rename = "agent/turns")]
    AgentTurns {
        target: AttachmentTarget,
        agent_id: crate::runtime::identity::AgentId,
        offset: Option<usize>,
        #[schemars(range(min = 1, max = 64))]
        limit: usize,
    },
    #[serde(rename = "initialize")]
    Initialize(InitializeParams),
    #[serde(rename = "server/info")]
    ServerInfo {},
    #[serde(rename = "server/diagnostics")]
    ServerDiagnostics {},
    #[serde(rename = "session/exportPrepare")]
    SessionExportPrepare { session_id: SessionId },
    #[serde(rename = "peer/status")]
    PeerStatus {
        session_id: SessionId,
        addresses: Vec<String>,
    },
    #[serde(rename = "peer/setInbox")]
    PeerSetInbox {
        session_id: SessionId,
        address: String,
        replies_only: bool,
    },
    #[serde(rename = "peer/reply")]
    PeerReply {
        session_id: SessionId,
        address: String,
        target_address: String,
        message: String,
        request_id: String,
    },
    #[serde(rename = "fleet/receipt")]
    FleetReceipt {
        command: crate::local_runtime::fleet::FleetCommand,
    },
    #[serde(rename = "fleet/list")]
    FleetList { after: Option<String> },
    #[serde(rename = "fleet/resources")]
    FleetResources { after: Option<String> },
    #[serde(rename = "fleet/cleanupSession")]
    FleetCleanupSession {
        session_id: SessionId,
        expected_target_revision: String,
    },
    #[serde(rename = "fleet/board")]
    FleetBoard {
        fleet_id: String,
        before: Option<String>,
    },
    #[serde(rename = "fleet/task")]
    FleetTask {
        fleet_id: String,
        request: crate::local_runtime::fleet::FleetTaskRequest,
    },
    #[serde(rename = "fleet/card")]
    FleetCard {
        fleet_id: String,
        request: crate::local_runtime::fleet::FleetCardRequest,
    },
    #[serde(rename = "fleet/command")]
    FleetCommand {
        command: crate::local_runtime::fleet::FleetCommand,
    },
    #[serde(rename = "session/searchMessages")]
    SessionSearchMessages(SessionSearchMessagesParams),
    #[serde(rename = "session/list")]
    SessionList {
        query: Option<String>,
        offset: usize,
        limit: usize,
    },
    /// Commit Session identity and validated initial settings without loading a runtime.
    /// An acknowledged identity remains committed when `durability_diagnostic` is present.
    #[serde(rename = "thread/start")]
    SessionCreate {
        #[serde(default, rename = "dynamicTools")]
        dynamic_tools: DynamicTools,
        settings: SessionPersistentState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input_references: Option<crate::local_runtime::session_inputs::SessionInputReferences>,
    },
    #[serde(rename = "session/read")]
    SessionRead {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        browse: bool,
    },
    /// Read durable history without loading runtime resources or acquiring control.
    #[serde(rename = "session/history")]
    SessionHistory {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        statistics: bool,
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
        at: rustx_session::reading::ConversationWindowAt,
        limit: usize,
    },
    /// Inspect durable trace without composing a runtime or acquiring control.
    #[serde(rename = "session/traceHistory")]
    SessionTraceHistory {
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
        before: Option<crate::observation::trace::TraceCursor>,
        limit: usize,
    },
    /// Locate one executed Tool occurrence within the selected node's retained lineage.
    #[serde(rename = "session/traceHistoryLocateTool")]
    SessionTraceHistoryLocateTool {
        session_id: SessionId,
        node_id: SessionNodeId,
        locator: crate::session_view::trace::TraceToolLocator,
    },
    #[serde(rename = "session/traceSearch")]
    SessionTraceSearch {
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
        query: String,
        before: Option<crate::observation::trace::TraceCursor>,
        limit: usize,
    },
    #[serde(rename = "session/traceHistoryDetail")]
    SessionTraceHistoryDetail {
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
        record_id: String,
    },
    #[serde(rename = "session/tracePage")]
    SessionTracePage {
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
        cut: crate::observation::cut::ViewSources,
        domain: String,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 32))]
        limit: usize,
    },
    #[serde(rename = "session/traceValueRead")]
    SessionTraceValueRead {
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
        cut: crate::observation::cut::ViewSources,
        domain: String,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        item_offset: u64,
        #[schemars(length(max = 32))]
        path: Vec<String>,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 65_536))]
        max_bytes: u32,
    },
    #[serde(rename = "session/traceContentRead")]
    SessionTraceContentRead {
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
        cut: crate::observation::cut::ViewSources,
        content_ref: rustx_observation::content::ContentRef,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 65_536))]
        max_bytes: u32,
    },
    #[serde(rename = "session/workflowRunSnapshotHeader")]
    SessionWorkflowRunSnapshotHeader {
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
        cut: crate::observation::cut::ViewSources,
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
    },
    #[serde(rename = "session/workflowRunSnapshotChunk")]
    SessionWorkflowRunSnapshotChunk {
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
        cut: crate::observation::cut::ViewSources,
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 65_536))]
        limit: usize,
    },
    #[serde(rename = "session/workflowTraceNode")]
    SessionWorkflowTraceNode {
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
        cut: crate::observation::cut::ViewSources,
        instance: rustx_transcript::runtime::workflow::WorkflowNodeInstance,
    },
    #[serde(rename = "session/historyContentRead")]
    SessionHistoryContentRead {
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
        cut: rustx_session::reading::EntryReadCut,
        content_ref: rustx_observation::content::ContentRef,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 65_536))]
        max_bytes: u32,
    },
    /// Continues a collection from an exact historical native window cut.
    #[serde(rename = "session/historyPage")]
    SessionHistoryPage {
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
        cut: rustx_session::reading::EntryReadCut,
        domain: String,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 32))]
        limit: usize,
    },
    /// Reads a selected historical metadata value in bounded byte ranges.
    #[serde(rename = "session/historyValueRead")]
    SessionHistoryValueRead {
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
        cut: rustx_session::reading::EntryReadCut,
        domain: String,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        item_offset: u64,
        #[schemars(length(max = 32))]
        path: Vec<String>,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 65_536))]
        max_bytes: u32,
    },
    #[serde(rename = "session/statistics")]
    SessionStatistics {
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
    },
    #[serde(rename = "session/summary")]
    SessionSummary { session_id: SessionId },
    #[serde(rename = "session/name")]
    SessionName { session_id: SessionId, name: String },
    /// Read one exact native node without runtime composition or tree enumeration.
    #[serde(rename = "session/node")]
    SessionNode {
        session_id: SessionId,
        node_id: SessionNodeId,
    },
    #[serde(rename = "session/nodeOriginHistory")]
    SessionNodeOriginHistory {
        session_id: SessionId,
        node_id: SessionNodeId,
        limit: usize,
    },
    #[serde(rename = "session/nodeValueRead")]
    SessionNodeValueRead {
        reference: crate::local_runtime::session::observation::SessionNodeValueRef,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 65_536))]
        max_bytes: u32,
    },
    #[serde(rename = "session/tree")]
    SessionTree {
        session_id: SessionId,
        offset: usize,
        limit: usize,
    },
    #[serde(rename = "session/boundaries")]
    SessionBoundaries {
        target: AttachmentTarget,
        offset: usize,
        limit: usize,
    },
    /// Page the retry families visible in the selected native node.
    #[serde(rename = "session/messageVersions")]
    SessionMessageVersions {
        session_id: SessionId,
        node_id: SessionNodeId,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: usize,
        #[schemars(range(min = 1, max = 32))]
        limit: usize,
    },
    #[serde(rename = "session/forkProjection")]
    SessionForkProjection {
        correlation: String,
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
        ledger: rustx_model::context::resources::LedgerFrontier,
        activation: rustx_model::context::checkpoint::ProjectionActivationId,
    },
    #[serde(rename = "thread/fork")]
    SessionFork {
        numbered_title: bool,
        correlation: String,
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
        surface_revision: rustx_session::working_set::SurfaceRevision,
        boundary: rustx_observation::content::CanonicalContentLocator,
        side: crate::local_runtime::session::LineageSide,
    },
    #[serde(rename = "session/forkReceipt")]
    SessionForkReceipt {
        session_id: SessionId,
        correlation: String,
    },
    #[serde(rename = "session/submitBranch")]
    SessionSubmitBranch {
        target: SessionInputTarget,
        ownership_generation: String,
        surface_revision: Option<rustx_session::working_set::SurfaceRevision>,
        boundary: rustx_observation::content::CanonicalContentLocator,
        correlation: String,
        replacement: Option<String>,
    },
    #[serde(rename = "session/branchReceipt")]
    SessionBranchReceipt {
        session_id: SessionId,
        correlation: String,
    },
    #[serde(rename = "session/branch")]
    SessionBranch {
        session_id: SessionId,
        node_id: SessionNodeId,
        surface_revision: rustx_session::working_set::SurfaceRevision,
        boundary: rustx_observation::content::CanonicalContentLocator,
        side: crate::local_runtime::session::LineageSide,
    },
    #[serde(rename = "session/deletePreview")]
    SessionDeletePreview { session_id: SessionId },
    #[serde(rename = "session/delete")]
    SessionDelete {
        session_id: SessionId,
        expected_target_revision: String,
    },
    #[serde(rename = "session/recoverDeletion")]
    SessionRecoverDeletion { session_id: SessionId },
    #[serde(rename = "thread/resume")]
    SessionAttach {
        #[serde(rename = "threadId")]
        thread_id: ConversationId,
    },
    /// Explicitly retry a terminal failed initialization. No-op when there is
    /// no failed owner; never creates a Session or admits/replays input.
    #[serde(rename = "session/retryInitialization")]
    SessionRetryInitialization {
        session_id: SessionId,
        node_id: Option<SessionNodeId>,
    },
    #[serde(rename = "session/editorRead")]
    SessionEditorRead {
        locator: super::editor_read::EditorLocator,
        block_index: u32,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 65_536))]
        max_bytes: u32,
    },
    #[serde(rename = "session/detach")]
    SessionDetach { target: AttachmentTarget },
    #[serde(rename = "session/attachmentStatus")]
    SessionAttachmentStatus { session_id: SessionId },
    #[serde(rename = "conversation/changes")]
    ConversationChanges {
        target: AttachmentTarget,
        offset: usize,
        attempt_id: crate::runtime::identity::AttemptId,
    },
    #[serde(rename = "conversation/changeDiff")]
    ConversationChangeDiff {
        target: AttachmentTarget,
        attempt_id: crate::runtime::identity::AttemptId,
        index: usize,
    },
    #[serde(rename = "conversation/contentRead")]
    ConversationContentRead {
        target: AttachmentTarget,
        #[serde(default)]
        agent_id: Option<crate::runtime::identity::AgentId>,
        content_ref: rustx_observation::content::ContentRef,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 65_536))]
        max_bytes: u32,
    },
    #[serde(rename = "item/interaction/valueRead")]
    InteractionValueRead {
        target: AttachmentTarget,
        interaction: InteractionRef,
        #[schemars(length(max = 32))]
        path: Vec<String>,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 65_536))]
        max_bytes: u32,
    },
    #[serde(rename = "conversation/checkpointValueRead")]
    ConversationCheckpointValueRead {
        target: AttachmentTarget,
        agent_id: Option<crate::runtime::identity::AgentId>,
        cut: crate::observation::cut::ViewSources,
        domain: String,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        item_offset: u64,
        #[schemars(length(max = 32))]
        path: Vec<String>,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 65_536))]
        max_bytes: u32,
    },
    #[serde(rename = "conversation/checkpointPage")]
    ConversationCheckpointPage {
        target: AttachmentTarget,
        #[serde(default)]
        agent_id: Option<crate::runtime::identity::AgentId>,
        cut: crate::observation::cut::ViewSources,
        domain: String,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        limit: usize,
    },
    #[serde(rename = "conversation/workflowRunSnapshotHeader")]
    ConversationWorkflowRunSnapshotHeader {
        target: AttachmentTarget,
        #[serde(default)]
        agent_id: Option<crate::runtime::identity::AgentId>,
        #[serde(default)]
        cut: Option<crate::observation::cut::ViewSources>,
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
    },
    #[serde(rename = "conversation/workflowRunSnapshotChunk")]
    ConversationWorkflowRunSnapshotChunk {
        target: AttachmentTarget,
        #[serde(default)]
        agent_id: Option<crate::runtime::identity::AgentId>,
        #[serde(default)]
        cut: Option<crate::observation::cut::ViewSources>,
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 65_536))]
        limit: usize,
    },
    #[serde(rename = "conversation/workflowTraceNode")]
    ConversationWorkflowTraceNode {
        target: AttachmentTarget,
        #[serde(default)]
        agent_id: Option<crate::runtime::identity::AgentId>,
        cut: crate::observation::cut::ViewSources,
        instance: rustx_transcript::runtime::workflow::WorkflowNodeInstance,
    },
    #[serde(rename = "session/checkpoint")]
    SessionCheckpoint {
        target: AttachmentTarget,
        /// Bounded loaded Trace identities to repair at the same snapshot cut.
        #[serde(default)]
        #[schemars(length(max = 8))]
        trace_records: Vec<crate::observation::trace::TraceCursor>,
    },
    #[serde(rename = "session/subscribe")]
    SessionSubscribe {
        target: AttachmentTarget,
        after_cursor: ViewCursor,
    },
    #[serde(rename = "turn/start")]
    TurnStart {
        target: SessionInputTarget,
        #[serde(rename = "inputId")]
        input_id: String,
        content: Vec<UserInputBlock>,
    },
    #[serde(rename = "turn/steer")]
    TurnSteer {
        target: SessionInputTarget,
        #[serde(rename = "inputId")]
        input_id: String,
        #[serde(rename = "expectedTurnId")]
        expected_turn_id: crate::runtime::identity::AttemptId,
        content: Vec<UserInputBlock>,
    },
    #[serde(rename = "inbound/queue")]
    InboundQueue {
        target: SessionInputTarget,
        #[serde(rename = "inputId")]
        input_id: String,
        content: Vec<UserInputBlock>,
    },
    #[serde(rename = "inbound/submissionLookup")]
    InboundSubmissionLookup {
        target: SessionInputTarget,
        #[serde(rename = "inputId")]
        input_id: String,
    },
    #[serde(rename = "inbound/edit")]
    InboundEdit {
        target: AttachmentTarget,
        #[serde(rename = "editId")]
        edit_id: String,
        expected: rustx_session::PendingInboundRef,
        text: String,
    },
    #[serde(rename = "inbound/remove")]
    InboundRemove {
        target: AttachmentTarget,
        expected: rustx_session::PendingInboundRef,
    },
    /// Promote one expected queued row, or every currently queued row, into the running attempt.
    #[serde(rename = "inbound/steer")]
    InboundSteer {
        target: AttachmentTarget,
        #[serde(rename = "expectedTurnId")]
        expected_turn_id: crate::runtime::identity::AttemptId,
        scope: rustx_session::PendingSteerScope,
    },
    #[serde(rename = "turn/interrupt")]
    TurnCancel {
        target: AttachmentTarget,
        #[serde(rename = "turnId")]
        turn_id: crate::runtime::identity::AttemptId,
    },
    #[serde(rename = "session/effectiveConfiguration")]
    ConfigurationGet { target: AttachmentTarget },
    #[serde(rename = "session/effectiveConfigurationValueRead")]
    ConfigurationValueRead {
        target: AttachmentTarget,
        reference: crate::local_runtime::configuration::effective_observation::EffectiveFieldRef,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 65_536))]
        max_bytes: u32,
    },
    #[serde(rename = "session/effectiveConfigurationPage")]
    ConfigurationPage {
        target: AttachmentTarget,
        revision: String,
        field: crate::local_runtime::configuration::effective_observation::EffectiveFieldName,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 32))]
        limit: usize,
    },
    #[serde(rename = "configuration/sourcesRead")]
    SourcesRead {
        target: crate::local_runtime::configuration::settings::SourceTarget,
    },
    /// Test a saved Model without creating a Session.
    #[serde(rename = "model/probe")]
    ModelProbe {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        model: rustx_declarations::model::catalog::ModelRef,
        source: crate::local_runtime::model_probe::ModelProbeSource,
    },
    #[serde(rename = "hooks/list")]
    HooksList {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution_session: Option<crate::local_runtime::session::SessionId>,
    },
    #[serde(rename = "hooks/read")]
    HooksRead {
        id: String,
        target: crate::local_runtime::configuration::settings::SourceTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution_session: Option<crate::local_runtime::session::SessionId>,
    },
    #[serde(rename = "hooks/write")]
    HooksWrite {
        id: String,
        expected_revision: String,
        action: crate::runtime::hooks::HookAction,
        target: crate::local_runtime::configuration::settings::SourceTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution_session: Option<crate::local_runtime::session::SessionId>,
    },
    /// Read a redacted Workspace MCP document from its authenticated Client.
    #[serde(rename = "mcp/sourceRead")]
    McpSourceRead {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<String>,
        target: crate::local_runtime::configuration::settings::SourceTarget,
        execution_session: crate::local_runtime::session::SessionId,
    },
    /// Browser authorization and local credential management.
    #[serde(rename = "mcp/oauth")]
    McpOauth {
        id: crate::runtime::identity::McpServerId,
        target: crate::local_runtime::configuration::settings::SourceTarget,
        url: String,
        grant: String,
        action: crate::mcp_oauth::OauthAction,
    },
    #[serde(rename = "python/workbench")]
    PythonWorkbench {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution_session: Option<crate::local_runtime::session::SessionId>,
        scope: rustx_execution_protocol::mcp::PythonSourceScope,
        name: String,
        action: rustx_execution_protocol::python::PythonAction,
    },
    /// Finite configuration connectivity check; never an Agent connection.
    #[serde(rename = "mcp/probe")]
    McpProbe {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        /// Exact Session for Client Workspace reads and stdio.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution_session: Option<crate::local_runtime::session::SessionId>,
        id: crate::runtime::identity::McpServerId,
        expected_revision: String,
    },
    #[serde(rename = "configuration/sourcePage")]
    SourcesPage {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        revision: String,
        field: crate::local_runtime::configuration::observation::SourceFieldName,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 32))]
        limit: usize,
    },
    #[serde(rename = "configuration/sourceValueRead")]
    SourcesValueRead {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        reference: crate::local_runtime::configuration::observation::SourceFieldRef,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 65_536))]
        max_bytes: u32,
    },
    /// Connection-owned expanded-document scratch, never a source publication.
    #[serde(rename = "workflow/documentBegin")]
    WorkflowDocumentBegin {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        byte_length: u32,
        sha256: String,
    },
    #[serde(rename = "workflow/documentWrite")]
    WorkflowDocumentWrite {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        reference: super::workflow_documents::WorkflowDocumentRef,
        offset: u32,
        data: String,
    },
    #[serde(rename = "workflow/documentFinish")]
    WorkflowDocumentFinish {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        reference: super::workflow_documents::WorkflowDocumentRef,
    },
    #[serde(rename = "workflow/documentRead")]
    WorkflowDocumentRead {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        reference: super::workflow_documents::WorkflowDocumentRef,
        offset: u32,
        max_bytes: u32,
    },
    #[serde(rename = "workflow/documentRelease")]
    WorkflowDocumentRelease {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        reference: super::workflow_documents::WorkflowDocumentRef,
    },
    #[serde(rename = "workflow/checkReportRead")]
    WorkflowCheckReportRead {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        reference: super::workflow_documents::WorkflowCheckReportRef,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        max_bytes: u32,
    },
    #[serde(rename = "workflow/checkReportRelease")]
    WorkflowCheckReportRelease {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        reference: super::workflow_documents::WorkflowCheckReportRef,
    },
    /// The Workflow files physically owned by exactly one source scope
    /// (Issue #491); never the merged effective catalog.
    #[serde(rename = "workflow/list")]
    WorkflowList {
        target: crate::local_runtime::configuration::settings::SourceTarget,
    },
    /// The complete authorized source of one exact Workflow file.
    #[serde(rename = "workflow/read")]
    WorkflowRead {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        id: rustx_transcript::runtime::workflow::WorkflowId,
    },
    /// Bounded, revision-fenced registered Model/Profile choices. No execution.
    #[serde(rename = "workflow/modelChoices")]
    WorkflowModelChoices {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        query: crate::local_runtime::workflow_authoring::WorkflowModelChoicesQuery,
        #[serde(default)]
        expected_revision: Option<String>,
    },
    /// Enumerate sources, read a source snapshot, continue it, or refresh it.
    /// This request never executes a Tool.
    #[serde(rename = "tools/catalog")]
    WorkflowToolCatalog {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        /// Exact Session authorized to list executable Client sources.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution_session: Option<crate::local_runtime::session::SessionId>,
        #[serde(default)]
        source: Option<String>,
        #[serde(default)]
        cursor: Option<crate::local_runtime::workflow_tools::WorkflowToolCatalogCursor>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        refresh: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_scope: Option<crate::runtime::resources::SourceScope>,
    },
    /// Offline structural check, optional explanation, and dependency
    /// admission in an explicit Workspace context of one candidate document.
    /// Executes nothing; writes nothing.
    #[serde(rename = "workflow/analyze")]
    WorkflowAnalyze {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        id: rustx_transcript::runtime::workflow::WorkflowId,
        document: Box<super::workflow_documents::WorkflowDocumentRef>,
        generation: String,
        #[serde(default)]
        query: Option<crate::runtime::workflow::authoring::WorkflowAnalysisQuery>,
    },
    #[serde(rename = "workflow/check")]
    WorkflowCheck {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        id: rustx_transcript::runtime::workflow::WorkflowId,
        document: Box<super::workflow_documents::WorkflowDocumentRef>,
        /// A User (Global) file's explicit Workspace dependency context. A
        /// Workspace file is always checked in its own Workspace.
        #[serde(default)]
        context: Option<std::path::PathBuf>,
        #[serde(default)]
        explain: bool,
    },
    #[serde(rename = "plugin/list")]
    PluginList(crate::local_runtime::plugin_management::PluginList),
    #[serde(rename = "plugin/refresh")]
    PluginRefresh(crate::local_runtime::plugin_management::PluginRefresh),
    #[serde(rename = "configuration/sourceWrite")]
    SourcesWrite {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution_session: Option<SessionId>,
        expected_revision: String,
        mutation: crate::local_runtime::configuration::settings::SourceMutation<
            Box<super::workflow_documents::WorkflowDocumentRef>,
        >,
    },
    #[serde(rename = "session/settings")]
    SettingsRead { session_id: SessionId },
    /// Stage UTF-8 JSON for one `SessionResources` value on this connection.
    #[serde(rename = "session/resourcesUpload")]
    ResourceUpload(ResourceUpload),
    /// Save a validated Session candidate at the current settings revision.
    #[serde(rename = "session/inputsWrite")]
    SessionInputsWrite {
        /// Consume a staged resource set in place of `session_resources`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resource_upload: Option<String>,
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plugin_edit: Option<crate::local_runtime::session_inputs::SessionPluginEdit>,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        expected_revision: u64,
        #[serde(default)]
        session_config: Option<
            crate::local_runtime::session_inputs::SessionInputChange<
                crate::local_runtime::session_inputs::SessionConfigContent,
            >,
        >,
        #[serde(default)]
        session_resources: Option<
            crate::local_runtime::session_inputs::SessionInputChange<
                crate::local_runtime::session_inputs::SessionResources,
            >,
        >,
    },
    #[serde(rename = "session/settingsValueRead")]
    SettingsValueRead {
        session_id: SessionId,
        reference: crate::local_runtime::configuration::observation::SessionSettingsRef,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 65_536))]
        max_bytes: u32,
    },
    #[serde(rename = "configuration/reconcile")]
    ConfigurationReconcile {
        target: crate::local_runtime::configuration::settings::SourceTarget,
    },
    #[serde(rename = "session/configurationValueRead")]
    SessionApplicationValueRead {
        session_id: SessionId,
        reference: crate::local_runtime::configuration::observation::SessionApplicationRef,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        #[schemars(range(min = 1_u32, max = 65_536_u32))]
        max_bytes: u32,
    },
    #[serde(rename = "session/configuration")]
    SessionConfiguration { session_id: SessionId },
}

impl Method {
    #[allow(clippy::too_many_lines)]
    pub(crate) const fn may_commit(&self) -> bool {
        match self {
            Self::Goal { control, .. } => {
                !matches!(control, rustx_events::goal_lifecycle::GoalControl::Show)
            }
            Self::McpCatalog { .. }
            | Self::PluginList(_)
            | Self::SkillsList { .. }
            | Self::SkillsRead { .. }
            | Self::FsReadFile { .. }
            | Self::FsReadToolFile { .. }
            | Self::FsReadDirectory { .. }
            | Self::FsGetMetadata { .. }
            | Self::ThreadToolsRead { .. }
            | Self::ThreadRead { .. }
            | Self::ThreadList { .. }
            | Self::ThreadStatusRead { .. }
            | Self::ThreadLoadedList { .. }
            | Self::InboundSubmissionLookup { .. }
            | Self::WorkflowScheduledRecovery { .. }
            | Self::SchedulePromptPage { .. }
            | Self::ScheduleCatalog { .. }
            | Self::ScheduleList { .. }
            | Self::ScheduleGet { .. }
            | Self::AuxiliaryStatus { .. }
            | Self::AuxiliaryResult { .. }
            | Self::AuxiliarySubmissionLookup { .. }
            | Self::AgentArtifactRead { .. }
            | Self::AgentDeliveryRead { .. }
            | Self::AgentDeliveryLocate { .. }
            | Self::ArtifactRead { .. }
            | Self::DeliveryRange { .. }
            | Self::DeliveryRead { .. }
            | Self::DeliveryLocate { .. }
            | Self::SessionUploadStatus { .. }
            | Self::Trace { .. }
            | Self::Projections { .. }
            | Self::TraceDetail { .. }
            | Self::TraceLive { .. }
            | Self::TraceLocateTool { .. }
            | Self::TraceLocateWorkflow { .. }
            | Self::AgentTraceLocateWorkflow { .. }
            | Self::ConversationTurns { .. }
            | Self::ModelGet { .. }
            | Self::ModelCatalog { .. }
            | Self::Capability { .. }
            | Self::SupervisedJobs { .. }
            | Self::JobOutput { .. }
            | Self::JobStatus { .. }
            | Self::JobList { .. }
            | Self::JobWait { .. }
            | Self::AgentAnswer { .. }
            | Self::AgentStatus { .. }
            | Self::AgentList { .. }
            | Self::AgentObserve { .. }
            | Self::AgentStatistics { .. }
            | Self::AgentWait { .. }
            | Self::AgentTrace { .. }
            | Self::AgentTraceDetail { .. }
            | Self::AgentTraceLocateTool { .. }
            | Self::AgentTranscript { .. }
            | Self::AgentTurns { .. }
            | Self::ServerInfo { .. }
            | Self::ServerDiagnostics { .. }
            | Self::FleetReceipt { .. }
            | Self::PeerStatus { .. }
            | Self::FleetList { .. }
            | Self::FleetResources { .. }
            | Self::FleetBoard { .. }
            | Self::SessionSearchMessages(..)
            | Self::SessionList { .. }
            | Self::SessionRead { .. }
            | Self::SessionHistory { .. }
            | Self::SessionTraceHistory { .. }
            | Self::SessionTraceSearch { .. }
            | Self::SessionTraceHistoryLocateTool { .. }
            | Self::SessionTraceHistoryDetail { .. }
            | Self::SessionTracePage { .. }
            | Self::SessionTraceValueRead { .. }
            | Self::SessionTraceContentRead { .. }
            | Self::SessionStatistics { .. }
            | Self::SessionSummary { .. }
            | Self::SessionNode { .. }
            | Self::SessionForkReceipt { .. }
            | Self::SessionBranchReceipt { .. }
            | Self::SessionNodeValueRead { .. }
            | Self::SessionNodeOriginHistory { .. }
            | Self::SessionHistoryContentRead { .. }
            | Self::SessionHistoryPage { .. }
            | Self::SessionHistoryValueRead { .. }
            | Self::SessionTree { .. }
            | Self::SessionBoundaries { .. }
            | Self::SessionMessageVersions { .. }
            | Self::SessionDeletePreview { .. }
            | Self::SessionCheckpoint { .. }
            | Self::ConversationContentRead { .. }
            | Self::ConversationChanges { .. }
            | Self::ConversationChangeDiff { .. }
            | Self::ConversationCheckpointPage { .. }
            | Self::InteractionValueRead { .. }
            | Self::ConversationCheckpointValueRead { .. }
            | Self::SessionAttachmentStatus { .. }
            | Self::SessionEditorRead { .. }
            | Self::ConfigurationGet { .. }
            | Self::ConfigurationValueRead { .. }
            | Self::ConfigurationPage { .. }
            | Self::SourcesRead { .. }
            | Self::SourcesPage { .. }
            | Self::SourcesValueRead { .. }
            | Self::WorkflowList { .. }
            | Self::WorkflowRead { .. }
            | Self::WorkflowDocumentBegin { .. }
            | Self::WorkflowDocumentWrite { .. }
            | Self::WorkflowDocumentFinish { .. }
            | Self::WorkflowDocumentRead { .. }
            | Self::WorkflowDocumentRelease { .. }
            | Self::WorkflowCheckReportRead { .. }
            | Self::WorkflowCheckReportRelease { .. }
            | Self::WorkflowModelChoices { .. }
            | Self::WorkflowToolCatalog { .. }
            | Self::WorkflowCheck { .. }
            | Self::WorkflowAnalyze { .. }
            | Self::SessionWorkflowRunSnapshotHeader { .. }
            | Self::SessionWorkflowRunSnapshotChunk { .. }
            | Self::SessionWorkflowTraceNode { .. }
            | Self::ConversationWorkflowRunSnapshotHeader { .. }
            | Self::ConversationWorkflowRunSnapshotChunk { .. }
            | Self::ConversationWorkflowTraceNode { .. }
            | Self::HooksList { .. }
            | Self::HooksRead { .. }
            | Self::McpSourceRead { .. }
            | Self::McpProbe { .. }
            | Self::SettingsRead { .. }
            | Self::SettingsValueRead { .. }
            | Self::SessionConfiguration { .. }
            | Self::SessionApplicationValueRead { .. } => false,
            Self::CommandExec(..)
            | Self::CommandWrite(..)
            | Self::CommandResize { .. }
            | Self::CommandTerminate { .. }
            | Self::FsWriteFile { .. }
            | Self::FsCreateDirectory { .. }
            | Self::FsRemove { .. }
            | Self::FsCopy { .. }
            | Self::FsMove { .. }
            | Self::FsWatch { .. }
            | Self::FsUnwatch { .. }
            | Self::ThreadName { .. }
            | Self::ThreadArchive { .. }
            | Self::ThreadUnarchive { .. }
            | Self::AuxiliaryClassify { .. }
            | Self::AuxiliaryBtw { .. }
            | Self::AuxiliaryCancel { .. }
            | Self::AuxiliaryDiscard { .. }
            | Self::DeliveryCancel { .. }
            | Self::SessionUploadPrepare { .. }
            | Self::SessionSwitchNode { .. }
            | Self::HooksWrite { .. }
            | Self::ModelProbe { .. }
            | Self::ModelSet { .. }
            | Self::ModelSelect { .. }
            | Self::CompactContext { .. }
            | Self::JobKill { .. }
            | Self::JobCancel { .. }
            | Self::AgentObserveCancel { .. }
            | Self::AgentSendMessage { .. }
            | Self::AgentInterrupt { .. }
            | Self::Initialize(..)
            | Self::SessionExportPrepare { .. }
            | Self::ThreadToolsProvide { .. }
            | Self::ThreadToolsStage { .. }
            | Self::ThreadToolsAbort { .. }
            | Self::SessionCreate { .. }
            | Self::WorkflowScheduledCancel { .. }
            | Self::WorkflowScheduledReconcile { .. }
            | Self::ScheduleCommand { .. }
            | Self::SessionName { .. }
            | Self::SessionFork { .. }
            | Self::SessionForkProjection { .. }
            | Self::SessionSubmitBranch { .. }
            | Self::SessionBranch { .. }
            | Self::FleetTask { .. }
            | Self::FleetCard { .. }
            | Self::PeerReply { .. }
            | Self::PeerSetInbox { .. }
            | Self::FleetCommand { .. }
            | Self::FleetCleanupSession { .. }
            | Self::SessionDelete { .. }
            | Self::SessionRecoverDeletion { .. }
            | Self::SessionAttach { .. }
            | Self::SessionRetryInitialization { .. }
            | Self::SessionDetach { .. }
            | Self::SessionSubscribe { .. }
            | Self::TurnStart { .. }
            | Self::TurnSteer { .. }
            | Self::InboundQueue { .. }
            | Self::InboundEdit { .. }
            | Self::InboundRemove { .. }
            | Self::InboundSteer { .. }
            | Self::TurnCancel { .. }
            | Self::PythonWorkbench { .. }
            | Self::McpOauth { .. }
            | Self::SourcesWrite { .. }
            | Self::PluginRefresh(_)
            | Self::ResourceUpload(_)
            | Self::SessionInputsWrite { .. }
            | Self::ConfigurationReconcile { .. } => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ErrorData {
    ConnectionClosed,
    EnvironmentUnauthorized,
    EnvironmentResourceNotFound,
    EnvironmentCapacityOrConflict,
    SessionInputInvalid,
    SessionInputSourceChanged,
    /// The Session's local execution endpoint does not exist or its
    /// admitted Client is gone; there is no fallback reader.
    ExecutionUnavailable,
    Auxiliary {
        reason: crate::runtime::auxiliary::submission::AuxiliaryFailure,
    },
    SessionFileRead {
        reason: rustx_transcript::tools::session_files::SessionFileReadFailure,
    },
    /// A newer Session binding superseded the model selection's fence.
    ModelSelectionConflict,
    /// The Session's published Model Catalog does not admit its configured
    /// selection, so no work is accepted until `session/setModel` commits a
    /// selection it does admit. Nothing falls back to a default.
    ModelUnavailable {
        diagnostic: String,
    },
    ArchivePreparationFailed {
        reason: crate::session_archive::SessionArchivePrepareError,
    },

    /// `job_id` echoes the requested Job handle or background execution.
    UnknownJob {
        job_id: String,
    },
    JobSettlementUnconfirmed {
        job_id: crate::runtime::identity::JobId,
    },
    /// `job_id` echoes the requested Job handle or background execution.
    JobPublicationAbandoned {
        job_id: String,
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
    AgentStopping {
        agent_id: crate::runtime::identity::AgentId,
    },
    AgentSettlement {
        agent_id: crate::runtime::identity::AgentId,
    },
    UnknownAgent {
        agent_id: crate::runtime::identity::AgentId,
    },
    AgentHistoryUnavailable {
        agent_id: crate::runtime::identity::AgentId,
    },
    UnknownSubagent {
        subagent_id: crate::runtime::identity::SubagentId,
    },
    SubagentHistoryUnavailable {
        subagent_id: crate::runtime::identity::SubagentId,
    },
    RequestCapacity,
    DuplicateRequestId,
    ObservationUnavailable {
        diagnostic: String,
    },
    ContentSourceUnavailable,
    InvalidRange,
    ReadCutExpired,
    CatalogExpired,
    CatalogItemTooLarge,
    ObservationCapacityExceeded,
    ObservationInUse,
    ResponseTooLarge,
    ResponseSerializationFailed,
    OutcomeUnknown,
    ResidencyCapacity,
    AttachmentCapacity,
    ServerDraining,
    UnknownSession {
        session_id: SessionId,
    },
    UnknownNode {
        session_id: SessionId,
        node_id: SessionNodeId,
    },
    SourceConflict {
        scope: crate::runtime::resources::SourceScope,
        expected: String,
        actual: String,
    },
    ResourceTransferRejected {
        reason: crate::local_runtime::configuration::settings::TransferRejection,
    },
    StaleSettings {
        expected: u64,
        actual: u64,
    },
    /// The native parser or compiler rejected a Workflow candidate; the file
    /// is unchanged.
    WorkflowInvalid {
        diagnostic: Box<crate::local_runtime::workflow_authoring::WorkflowDiagnostic>,
    },
    InteractionNotPending {
        interaction: InteractionRef,
    },
    InteractionAuditFailed {
        interaction: InteractionRef,
    },
    CommittedDurabilityUncertain,
    UnsupportedVersion {
        supported: u16,
        requested: u16,
    },
    NotInitialized,
    AlreadyInitialized,
    /// The client cancelled this delivery request before publication.
    DeliveryCancelled,
    ObservationCancelled,
    SubscriptionSuperseded,
    StaleAttachment,
    StaleRuntime,
    /// Direct `turn/steer` was not admitted because the expected Turn is stale or not steerable.
    SteerUnavailable,
    InvalidState,
    InvalidParams,
    HostUploadRejected {
        reason: super::host_upload::HostUploadRefusal,
    },
    PeerUncertain,
    FleetTaskRejected,
    OperationFailed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<ErrorData>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TurnInputDisposition {
    Started,
    Steered,
}

/// Client replies to live server-originated requests. RPC identity is scoped
/// to the server incarnation; it is never a tool execution or history ID.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum ClientReply {
    Success(ClientSuccess),
    Error(ClientError),
}
impl ClientReply {
    #[must_use]
    pub fn id(&self) -> &RequestId {
        match self {
            Self::Success(v) => &v.id,
            Self::Error(v) => &v.id,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientSuccess {
    pub jsonrpc: JsonRpcVersion,
    pub id: RequestId,
    pub result: serde_json::Value,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientError {
    pub jsonrpc: JsonRpcVersion,
    pub id: RequestId,
    pub error: ClientRpcError,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientRpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct ServerRequest {
    pub jsonrpc: JsonRpcVersion,
    pub id: RequestId,
    #[serde(flatten)]
    pub call: ServerRequestMethod,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "method", content = "params", deny_unknown_fields)]
pub enum ServerRequestMethod {
    #[serde(rename = "item/tool/call")]
    ToolCall(HostToolCall),
    /// rustX's native approval, questionnaire and Workflow review extension.
    /// The finite header retains its source-owned chunked body contract.
    #[serde(rename = "item/interaction/request")]
    Interaction {
        #[serde(rename = "threadId")]
        thread_id: ConversationId,
        interaction: Box<crate::observation::interaction::ViewInteractionHeader>,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostToolCall {
    pub thread_id: ConversationId,
    pub turn_id: crate::runtime::identity::AttemptId,
    pub call_id: crate::runtime::identity::ToolCallId,
    pub namespace: Option<String>,
    pub tool: String,
    pub arguments: serde_json::Value,
    /// Address of this particular recipient for chunked results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_scope: Option<Box<super::host_upload::HostUploadScope>>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostToolResponse {
    pub success: bool,
    pub content_items: Vec<HostToolContent>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum HostToolContent {
    #[serde(rename = "inputText")]
    Text { text: String },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServerRequestResolved {
    pub request_id: RequestId,
    pub thread_id: ConversationId,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum ServerResolvedMethod {
    #[serde(rename = "serverRequest/resolved")]
    Resolved,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum ServerMessage {
    Request(ServerRequest),
    Resolved {
        jsonrpc: JsonRpcVersion,
        method: ServerResolvedMethod,
        params: ServerRequestResolved,
    },
}

/// Success and failure are exclusive, including on deserialization.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(remote = "Self", untagged)]
pub enum Response {
    Success(Box<Success<MethodResult>>),
    Failure(Failure),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Success<R> {
    pub jsonrpc: JsonRpcVersion,
    pub id: RequestId,
    pub result: R,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Failure {
    pub jsonrpc: JsonRpcVersion,
    pub id: Option<RequestId>,
    pub error: RpcError,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArtifactContinuation {
    pub version: String,
    pub offset: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArtifactPage {
    pub version: String,
    pub offset: String,
    pub bytes: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum MethodResult {
    SessionSearchMessages(SessionSearchMessagesResult),
    PeerStatus { status: Option<crate::local_runtime::peer::PeerStatus> },
    PeerInbox { status: crate::local_runtime::peer::PeerStatus },
    PeerReply { receipt: crate::local_runtime::peer::PeerReceipt },
    FleetReceipt { outcome: Option<crate::local_runtime::fleet::FleetOutcome> },
    FleetResources { page: crate::local_runtime::session_runtime_manager::resources::ResourcePage },
    Fleets { fleets: Vec<crate::local_runtime::fleet::Fleet>, next: Option<String> },
    FleetBoard { page: crate::local_runtime::fleet::BoardPage },
    FleetTask { result: crate::local_runtime::fleet::FleetTaskResult },
    FleetCard { result: crate::local_runtime::fleet::FleetCardResult },
    FleetCommand { outcome: crate::local_runtime::fleet::FleetOutcome },
    HostUploadAccepted { duplicate: bool },
    Skills {
        page: crate::local_runtime::skill_management::SkillPage,
        authority: WorkspaceCatalogAuthority,
    },
    SkillContent { content: crate::local_runtime::skill_management::SkillContent },
    CommandExec { result: super::command::ExecResult },
    EnvironmentAccepted {},
    FileChunk { chunk: crate::local_runtime::environment::files::FileChunk },
    FileMetadata { metadata: crate::local_runtime::environment::files::FileMetadata },
    DirectoryPage { page: crate::local_runtime::environment::files::DirectoryPage },
    ThreadToolsStaged { catalog: HostCatalog },
    ThreadToolsAborted {},
    ThreadToolsProvided {},
    ThreadToolsPage { catalog: HostCatalog, definitions: Vec<crate::tools::host::HostToolDefinition> },
    Thread { thread: super::thread_status::Thread },
    Threads { data: Vec<super::thread_status::ThreadSummary>, next_offset: Option<usize> },
    ThreadStatuses { data: Vec<Option<super::thread_status::ThreadStatusEntry>> },
    LoadedThreads { data: Vec<super::thread_status::ThreadStatusEntry>, next_offset: Option<usize> },
    InboundSubmission { acceptance: Option<rustx_session::inbox::InboundAcceptance>, gate: Option<rustx_session::hooks::HookSubmissionStatus> },
    TurnInputAccepted {
        #[serde(rename = "turnId")]
        turn_id: crate::runtime::identity::AttemptId,
        disposition: TurnInputDisposition,
        message_id: MessageId,
        inbound_sequence: crate::runtime::inbound::InboundSequence,
    },
    ScheduledWorkflowRecovery { recovery:Option<crate::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowRecovery> },

    /// Raw UTF-8 bytes can split a character across pages. A missing page value
    /// means the schedule no longer has a frozen prompt at the requested revision.
    SchedulePromptPage { data_base64: Option<String> },
    ScheduleCatalog { page: crate::local_runtime::session_runtime_manager::ScheduleCatalogPage },
    Schedules {
        schedules: Vec<crate::scheduler::ScheduleValue>,
        next_offset: Option<u64>,
    },
    Schedule { schedule: Option<crate::scheduler::ScheduleValue> },
    ScheduleCommand { result: crate::scheduler::ScheduleCommandResult },
    WorkspaceChanges { summary: Option<crate::workspace_changes::ChangesSummary> },
    WorkspaceChangeDiff { comparison: Option<crate::workspace_changes::FileComparison> },
    AuxiliarySubmitted { receipt: crate::runtime::auxiliary::external::AuxiliarySubmissionReceipt },
    AuxiliaryStatus { status: crate::runtime::auxiliary::external::AuxiliaryStatus },
    AuxiliaryResult { result: Option<crate::runtime::auxiliary::delivery::AuxiliaryResult> },
    AuxiliarySubmissionLookup { lookup: crate::runtime::auxiliary::external::AuxiliarySubmissionLookup },
    AuxiliaryCancelled { accepted: bool },
    AuxiliaryDiscarded { discarded: bool },

    SessionFileRange {
        file: rustx_transcript::tools::session_files::SessionFileReference,
        version: String,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        bytes: u64,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        eof: bool,
        data: String,
    },
    SessionFileBytes {
        file: rustx_transcript::tools::session_files::SessionFileReference,
        data: String,
    },
    DeliveryCancel {
        accepted: bool,
    },
    SessionFileLocation {
        file: rustx_transcript::tools::session_files::SessionFileReference,
        /// Absolute path in the server's filesystem namespace.
        path: String,
        /// Lossless decimal device/inode of the verified regular leaf.
        device: String,
        inode: String,
    },
    SessionArchive {
        download: super::archive_download::ArchiveDownloadDescriptor,
    },
    InboundMutation {
        outcome: rustx_session::PendingMutationOutcome,
    },
    ArtifactBytes {
        data: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        page: Option<ArtifactPage>,
    },
    ArtifactDownload {
        download: super::archive_download::ArchiveDownloadDescriptor,
    },
    UploadPrepared {
        transfer: super::upload_transfer::UploadDescriptor,
    },
    UploadStatus {
        outcome: crate::local_runtime::session::uploads::UploadOutcome,
    },
    Diagnostics {
        snapshot: crate::app_server::host::ServerDiagnostics,
    },
    ContextCompacted {
        compaction: Option<crate::observation::head::ViewCompaction>,
    },
    /// No eligible historical material was available to compact.
    ContextCompactionSkipped,
    Projections {
        page: crate::session_view::projection_history::ProjectionPage,
    },
    Trace {
        page: crate::observation::trace::TracePage,
        /// Complete input prefix examined; resubmit any remaining interests.
        #[schemars(range(max = 128))]
        refreshed: usize,
    },
    TraceLive {
        observation: crate::session_view::trace::live_inspection::TraceLiveInspection,
    },
    TraceToolLocation {
        location: Option<crate::session_view::trace::TraceToolLocation>,
    },
    TraceWorkflowLocation {
        location: Option<crate::session_view::trace::TraceWorkflowLocation>,
    },
    SessionHistory {
        conversation_id: ConversationId,
        window: crate::session_view::snapshot::ConversationWindow,
    },
    SessionStatistics {
        conversation_id: ConversationId,
        read_cut: crate::observation::cut::ViewSources,
        statistics: crate::observation::statistics::ConversationStatistics,
        occupancy: Option<crate::observation::occupancy::ViewContextOccupancy>,
    },
    SessionTraceHistory {
        conversation_id: ConversationId,
        page: crate::observation::trace::TracePage,
    },
    SessionTraceHistoryDetail {
        conversation_id: ConversationId,
        page: crate::session_view::checkpoint::CheckpointPage,
    },
    TranscriptWindow {
        window: crate::session_view::snapshot::ConversationWindow,
    },
    ConversationTurns {
        page: crate::observation::turn::ObservedTurnPage,
    },
    GoalMutation {
        reference: Option<rustx_transcript::goal::GoalRef>,
    },
    SupervisedJobs { jobs: Vec<rustx_transcript::tools::background::JobSnapshot>, next_offset: Option<usize> },
    JobOutput { result: Box<rustx_transcript::tools::background::JobOutput> },
    JobKill { result: Box<rustx_transcript::tools::background::JobKill> },
    JobPage { page: crate::session_view::snapshot::ViewJobPage },
    JobCancellationAccepted { job_id: crate::runtime::identity::ToolExecutionId },
    AgentInterruptionAccepted { agent_id: crate::runtime::identity::AgentId, activation_id: Option<crate::runtime::identity::SubagentId> },
    JobOutcome {
        job_id: crate::runtime::identity::ToolExecutionId,
        state: rustx_transcript::tools::background::BackgroundLifecycle,
    },
    AgentObserveCancelled {
        accepted: bool,
    },
    AgentObserve {
        observation: crate::session_view::agent_observation::AgentObservation,
    },
    AgentAnswer { receipt: serde_json::Value },
    AgentStatistics {
        metrics: crate::observation::statistics::AgentStatistics,
    },
    AgentMessage {
        agent_id: crate::runtime::identity::AgentId,
        activation_id: crate::runtime::identity::SubagentId,
        resumed: bool,
    },
    AgentWait {
        agent_id: crate::runtime::identity::AgentId,
        activation_id: Option<crate::runtime::identity::SubagentId>,
        outcome: Option<crate::runtime::subagent::SubagentState>,
    },
    Initialized {
        /// Opaque process-owner identity, stable across transport reconnects. Not permission.
        authority_id: String,
        protocol_version: u16,
        capabilities: ServerCapabilities,
    },
    ServerInfo {
        capabilities: ServerCapabilities,
    },
    Session {
        session: crate::local_runtime::session::SessionSnapshot,
        #[serde(skip_serializing_if = "Option::is_none")]
        idle_history_generation: Option<String>,
    },
    EditorPage {
        page: super::editor_read::EditorPage,
    },
    BranchAccepted {
        session: crate::local_runtime::session::SessionSnapshot,
        message_id: MessageId,
        inbound_sequence: crate::runtime::inbound::InboundSequence,
    },
    ForkReceiptMissing {},
    BranchReceiptMissing {},
    SessionTransition {
        thread: super::thread_status::Thread,
        session: crate::local_runtime::session::SessionSnapshot,
        editor: Option<super::editor_read::EditorLocator>,
        durability_diagnostic: Option<String>,
    },
    SessionSummary {
        summary: super::thread_status::SessionSummary,
    },
    Sessions {
        sessions: Vec<super::thread_status::SessionSummary>,
        next_offset: Option<usize>,
    },
    Node {
        node: crate::local_runtime::session::observation::SessionNodeObservation,
    },
    NodeValueChunk {chunk:crate::local_runtime::session::observation::SessionNodeValueChunk},
    Tree {
        nodes: Vec<crate::local_runtime::session::observation::SessionNodeObservation>,
        next_offset: Option<usize>,
    },
    Boundaries {
        /// The exact committed head the page was selected against.
        surface_revision: rustx_session::working_set::SurfaceRevision,
        boundaries: Vec<crate::local_runtime::session::observation::SessionUserMessageBoundaryObservation>,
        next_offset: Option<usize>,
    },
    SessionMessageVersions {
        page: crate::local_runtime::session::observation::SessionMessageVersionsPage,
    },
    Deletion {
        result: crate::app_server::session_deletion::SessionDeletionResult,
    },
    Attached {
        target: AttachmentTarget,
        configuration_revision: Option<u64>,
        attachment_kind: AttachmentKind,
        observation_source: ObservationSource,
    },
    AttachmentStatus {
        target: Option<AttachmentTarget>,
        configuration_revision: Option<u64>,
    },
    InitializationRetryAccepted {},
    ContentChunk {
        chunk: rustx_observation::content::ContentChunk,
    },
    DomainPage {
        page: crate::session_view::checkpoint::CheckpointPage,
    },
    InteractionValueChunk {
        interaction: InteractionRef,
        path: Vec<String>,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        offset: u64,
        bytes_base64: String,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        readable_end: u64,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        next_offset: Option<u64>,
    },
    CheckpointValueChunk {
        chunk: crate::session_view::checkpoint::CheckpointValueChunk,
    },
    CheckpointPage {
        page: crate::session_view::checkpoint::CheckpointPage,
    },
    WorkflowRunSnapshotHeader {
        header: Option<crate::runtime::workflow::WorkflowRunSnapshotHeader>,
    },
    WorkflowRunSnapshotChunk {
        chunk: Option<crate::runtime::workflow::WorkflowRunSnapshotChunk>,
    },
    WorkflowTraceNode {
        node: Option<rustx_session::observation::WorkflowTraceNode>,
    },
    Checkpoint {
        checkpoint: Box<crate::session_view::checkpoint::ViewCheckpoint>,
    },
    Detached {},
    Subscribed {
        registration_id: String,
        target: AttachmentTarget,
        after_cursor: ViewCursor,
        /// Durable Journal frontier captured before subscription. Absent for an empty Journal.
        #[serde(skip_serializing_if = "Option::is_none")]
        journal_through: Option<u64>,
    },
    InboundAccepted {
        message_id: MessageId,
        inbound_sequence: crate::runtime::inbound::InboundSequence,
    },
    CancellationAccepted {
        attempt_id: crate::runtime::identity::AttemptId,
    },
    InteractionSettled {
        interaction: InteractionRef,
    },
    ConfigurationValueChunk {chunk:crate::local_runtime::configuration::effective_observation::EffectiveValueChunk},
    ConfigurationPage {page:crate::local_runtime::configuration::effective_observation::EffectivePage},
    ConfigurationReceipt {
        scope: String,
        version: u64,
    },
    Plugins {
        page: Box<crate::local_runtime::plugin_management::PluginInventoryPage>,
    },
    PluginRefreshed {
        result: crate::local_runtime::plugin_management::PluginRefreshResult,
    },
    SourcesWritten {
        revision: String,
        configuration_revision: Option<u64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        diagnostics: Vec<crate::plugins::PluginDiagnostic>,
    },
    ModelSet {
        settings_revision: u64,
    },
    EffectiveConfiguration {
        projection: Box<crate::local_runtime::configuration::effective_observation::BoundedEffectiveConfiguration>,
    },
    ModelProbe {
        outcome: crate::local_runtime::model_probe::ModelProbeOutcome,
    },
    HookDetail {
        rule: crate::runtime::hooks::HookRule,
        revision: String,
        grant: Option<crate::runtime::hooks::WorkspaceHookGrant>,
    },
    HookWritten,
    HookCatalog { rules:Vec<crate::runtime::hooks::CatalogRule> },
    McpSource {
        authority: WorkspaceCatalogAuthority,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        plugins: Vec<crate::runtime::capability_inspection::ResourceDefinition>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_cursor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<
            crate::local_runtime::configuration::settings::SourceView<
                std::collections::BTreeMap<
                    crate::runtime::identity::McpServerId,
                    crate::local_runtime::configuration::settings::McpView,
                >,
            >,
        >,
    },
    PythonWorkbench {result: rustx_execution_protocol::python::PythonOutcome},
    McpOauth { result: crate::mcp_oauth::OauthResult },
    McpProbe {
        result: crate::local_runtime::mcp_probe::McpProbeResult,
    },
    SourcePage {
        page: crate::local_runtime::configuration::observation::SourceFieldPage,
    },
    SourceValueChunk {
        chunk: crate::local_runtime::configuration::observation::SourceValueChunk,
    },
    SourceSettings {
        projection: Box<crate::local_runtime::configuration::observation::BoundedSourceSettings>,
    },
    WorkflowDocument { reference: super::workflow_documents::WorkflowDocumentRef },
    WorkflowDocumentChunk { chunk: super::workflow_documents::WorkflowDocumentChunk },
    WorkflowDocumentAccepted {},
    WorkflowLibrary {
        library: crate::local_runtime::workflow_authoring::WorkflowLibrary,
    },
    WorkflowSource {
        source: Box<crate::local_runtime::workflow_authoring::WorkflowSource<Box<super::workflow_documents::WorkflowDocumentRef>>>,
    },
    WorkflowModelChoices {
        choices: crate::local_runtime::workflow_authoring::WorkflowModelChoices,
    },
    WorkflowToolCatalog {
        catalog: crate::local_runtime::workflow_tools::WorkflowToolCatalog,
    },
    WorkflowCheck { report: super::workflow_documents::WorkflowCheckReportRef },
    WorkflowCheckReportChunk { chunk: super::workflow_documents::WorkflowCheckReportChunk },
    WorkflowCheckReportReleased {},
    WorkflowAnalysis {
        report: Box<crate::local_runtime::workflow_authoring::WorkflowAnalysisReport>,
    },
    SessionConfiguration {
        projection: Option<crate::local_runtime::configuration::observation::BoundedSessionApplication>,
    },
    SessionApplicationValueChunk { chunk: crate::local_runtime::configuration::observation::SessionApplicationChunk },
    SettingsValueChunk {
        chunk: crate::local_runtime::configuration::observation::SessionSettingsChunk,
    },
    Settings {
        projection: crate::local_runtime::configuration::observation::BoundedSessionSettings,
    },
    ResourceUploadAccepted {
        upload_id: String,
    },
    SessionInputsWritten {
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        revision: u64,
    },
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ServerCapabilities {
    pub upload_policy: crate::local_runtime::session::uploads::UploadPolicy,
    pub multi_session: bool,
    pub shared_writable_clients: bool,
    pub headless_interactions: bool,
    /// Ordinary trusted clients may read committed deliveries. Native resource,
    /// provenance, size and connection-lifetime checks still apply.
    pub delivery_access: bool,
    pub experimental_methods: Vec<String>,
}

impl Default for ServerCapabilities {
    fn default() -> Self {
        Self {
            upload_policy: crate::local_runtime::session::uploads::UPLOAD_POLICY,
            multi_session: true,
            shared_writable_clients: true,
            headless_interactions: true,
            delivery_access: true,
            experimental_methods: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct Notification {
    pub jsonrpc: JsonRpcVersion,
    #[serde(flatten)]
    pub notification: NotificationMethod,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "method", content = "params", deny_unknown_fields)]
pub enum NotificationMethod {
    #[serde(rename = "command/exec/outputDelta")]
    CommandOutputDelta(super::command::OutputDelta),
    #[serde(rename = "fs/changed")]
    FsChanged(super::filesystem::Changed),
    #[serde(rename = "thread/status/changed")]
    ThreadStatusChanged(super::thread_status::ThreadStatusEntry),
    #[serde(rename = "thread/status/resyncRequired")]
    ThreadStatusResyncRequired {},
    /// Task definitions or their latest trigger changed; clients re-read native facts.
    #[serde(rename = "schedule/changed")]
    ScheduleChanged {},
    #[serde(rename = "auxiliary/segment")]
    Auxiliary {
        target: AttachmentTarget,
        registration_id: String,
        segment: rustx_transcript::runtime::auxiliary::observer::AuxiliarySegment,
    },
    /// Retire this Session's execution generations through the inclusive native watermark.
    #[serde(rename = "session/ownershipRetired")]
    OwnershipRetired {
        session_id: SessionId,
        /// Exact decimal integer; independent of notification delivery sequence.
        retired_through: String,
    },
    #[serde(rename = "configuration/changed")]
    ConfigurationChanged {
        application: crate::local_runtime::configuration::observation::BoundedSessionApplication,
    },
    /// The latest automatic `rustx.toml` repair observation of one source
    /// changed (Issue #464).
    ///
    /// Source-scoped: it names a `SourceTarget`, never a Session, attachment
    /// or application scope, and it says nothing about runtime application,
    /// which `configuration/changed` reports separately. A connection observes
    /// the User source and each Workspace source it addressed, the least
    /// recently addressed of its 64 Workspaces forgotten first. Each admission
    /// of a source — including addressing a forgotten one again — announces
    /// its current level once, then every change of it, and a delivered
    /// receipt the finite ledger later forgets is followed by its absence
    /// once. `receipt: null` says the finite process-local ledger retains no
    /// receipt for the source — never recorded, withdrawn, or forgotten —
    /// never that the document is valid, which only a source read reports.
    /// It is a state, not a repair, and presents nothing. Delivery is
    /// level-triggered: after a gap, the authoritative
    /// `configuration/sourcesRead` carries the same receipts. A notice is not
    /// history: one receipt id is one repair occurrence, and a later notice
    /// may carry it again at a higher `sequence`.
    #[serde(rename = "configuration/sourceRepairChanged")]
    SourceRepairChanged {
        target: crate::local_runtime::configuration::settings::SourceTarget,
        receipt: Option<crate::local_runtime::configuration::repair::ConfigRepairReceipt>,
        /// The native repair-ledger sequence this level is current at. Within
        /// one App Server authority it orders this observation against every
        /// other observation of the same source, including the
        /// `repair_sequence` of a `configuration/sourcesRead`: the higher one
        /// is the newer, and two at one sequence agree.
        sequence: u64,
    },
    #[serde(rename = "session/view")]
    View {
        registration_id: String,
        target: AttachmentTarget,
        view: std::sync::Arc<crate::session_view::checkpoint::ViewCheckpoint>,
    },
    #[serde(rename = "session/delta")]
    ViewDelta {
        registration_id: String,
        target: AttachmentTarget,
        delta: std::sync::Arc<crate::session_view::delta::ViewDelta>,
    },
    /// Source preparation failed. This registration is fenced without consuming a Cursor;
    /// recovery requires an explicit checkpoint/subscription after the source is serviceable.
    #[serde(rename = "session/observationUnavailable")]
    ObservationUnavailable {
        registration_id: String,
        target: AttachmentTarget,
        #[schemars(length(max = 512))]
        message: String,
    },
    #[serde(rename = "session/closed")]
    Closed { target: AttachmentTarget },
    /// Invalidate the named Session summary. When `catalog_changed` is true,
    /// membership or recency order may have changed; reread `session/list` from native authority.
    ///
    /// It is an *invalidation*, not a value: it carries no metadata, makes no
    /// durability claim beyond the catalog commit that produced it, and is not
    /// canonical history, an Agent event, an Attempt event, or a Conversation
    /// runtime cursor. It is addressed by Session identity alone — no
    /// attachment target — because Session metadata belongs to the Session and
    /// not to whichever Conversation of it a client happens to display, and
    /// because observing metadata must never require holding a runtime
    /// attachment.
    ///
    /// Creation, copies and deletion invalidate catalog membership at visibility;
    /// asynchronous display-projection
    /// publication refreshes metadata: the Session's first ordinary root-lineage user message is
    /// committed canonically first, and its derived `preview` is committed to
    /// the catalog afterwards, so a client that read `session/summary` in
    /// between legitimately cached `preview: null`.
    #[serde(rename = "session/summaryInvalidated")]
    SummaryInvalidated {
        session_id: SessionId,
        /// Membership may have changed; reread the catalog and invalidate the named summary.
        /// False invalidates only the named Session's display metadata.
        catalog_changed: bool,
    },
}

/// Direction-specific server output. Generic client replies cannot weaken
/// validation of typed server responses sharing the same JSON-RPC envelope.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum ServerOutput {
    Response(Response),
    Notification(Notification),
    Callback(ServerMessage),
}

/// Complete public wire surface used by schema and client generation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum ProtocolMessage {
    Request(Box<Request>),
    HostUpload(Box<super::host_upload::HostUploadEnvelope>),
    Response(Response),
    Notification(Notification),
    ServerMessage(ServerMessage),
    ClientReply(ClientReply),
}

#[cfg(test)]
mod lifecycle_protocol_tests {
    use super::Method;

    #[test]
    fn t01_request_id_budget_counts_encoded_utf8_and_escaping() {
        use super::RequestId;
        for text in ["a".repeat(254), "\n".repeat(127), "é".repeat(127)] {
            assert!(RequestId::String(text.clone()).is_valid());
            assert!(!RequestId::String(format!("{text}a")).is_valid());
        }
        for integer in [-9_007_199_254_740_991, 9_007_199_254_740_991] {
            assert!(RequestId::Integer(integer).is_valid());
        }
        for integer in [-9_007_199_254_740_992, 9_007_199_254_740_992] {
            assert!(!RequestId::Integer(integer).is_valid());
        }
    }

    #[test]
    fn retired_controls_are_not_wire_aliases() {
        for method in [
            "background/status",
            "background/cancel",
            "subagent/status",
            "subagent/cancel",
            "subagent/transcript",
            "execution/status",
            "execution/steer",
            "session/unload",
            "session/projectionDetail",
        ] {
            assert!(
                serde_json::from_value::<Method>(
                    serde_json::json!({"method": method, "params": {}})
                )
                .is_err(),
                "retired method {method}"
            );
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    Writable,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObservationSource {
    Live,
}

/// Authority governing a Workspace catalog read for a Session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceCatalogAuthority {
    /// User-level sources are authored and read on the Server.
    Authoring,
    /// The live Execution Client owns the Workspace sources.
    Client,
}

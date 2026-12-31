//! Finite display descriptors indexed by their native immutable source commit.
//! These indexes are derived read layouts, never canonical/model-context authority.
use crate::observation::cut::{CollectionFrontier, ContentBinding};
use crate::observation::transcript::RuntimeClientTranscriptEntry;
use rustx_conversation::SurfaceRevision;
use rustx_types::message::types::MessageBlock;
use rustx_types::runtime::identity::MessageId;
use serde::{Deserialize, Serialize};

pub use rustx_types::observation::content;
pub use rustx_types::observation::goal;
pub use rustx_types::observation::preflight;
pub use rustx_types::observation::structural_json;
pub mod bounded;

pub mod capture;
pub mod code_mode;
pub mod cut;
pub mod delivery;
pub mod failure;
pub mod head;
pub mod interaction;
pub mod metadata;
pub mod model_recovery;
pub mod occupancy;
pub mod statistics;
pub mod status;
pub mod tool;
pub mod trace;
pub mod transcript;
pub mod turn;

pub use crate::trace::{
    RequestReadSummary, TraceAdoptionClass, TraceAdoptionPage, TraceBootstrapFact,
    TraceCanonicalSummary, TraceCompactionCallIds, TraceFactData, TraceFactHeader, TraceFactKind,
    TraceFactQuery, TraceFactScope, TraceRequestContextPage, TraceRequestPredecessorHeader,
    TraceTerminalClass, TraceTerminalHeader, TraceToolProposalSummary,
};

pub const HEADER_PAGE_MAX: usize = 32;
pub const HEADER_ENCODED_MAX: usize = 16_384;

/// The bounded transcript row whose response facts are needed at one native cut.
#[derive(Debug, Clone)]
pub struct ResponsePageSelection {
    pub cursor: u64,
    pub kind: ResponsePageSelectionKind,
}

#[derive(Debug, Clone)]
pub enum ResponsePageSelectionKind {
    Process,
    Message(MessageId),
    /// The exact descriptor field; malformed or absent locators do not select a response.
    Deferred(Option<serde_json::Value>),
}

/// Finite response facts assembled in the same read transaction as their native owners.
#[derive(Debug, Clone)]
pub struct ResponsePageItem {
    pub process: Option<crate::observation::turn::TurnProcessView>,
    pub response: Option<crate::observation::turn::CompletedResponseView>,
    pub failure_deferred: bool,
    pub models: Option<(u64, u64, Option<u64>)>,
    pub identity_fields: Vec<ResponseIdentityField>,
}

#[derive(Debug, Clone)]
pub struct ResponsePage {
    /// Same length and order as the selections, including rows with no owner.
    pub items: Vec<ResponsePageItem>,
    pub statistics: Option<crate::observation::statistics::ConversationStatistics>,
}

/// Bounded live checkpoint domains observed together at one native read cut.
/// Original source values and explicit trace pages remain independently readable.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckpointHead {
    pub transcript: crate::observation::transcript::RuntimeClientTranscriptPage,
    /// Complete body plus response decoration, owned by native read evidence.
    /// Internal only: page serialization and public cursor contracts are unchanged.
    pub transcript_rows: Vec<crate::observation::transcript::PreparedTranscriptRow>,
    pub occupancy: Option<crate::observation::occupancy::RuntimeClientContextOccupancy>,
    pub trace_total: u64,
    pub projection_head: Option<crate::observation::head::RuntimeClientProjectionHeadView>,
}
/// Durable visit lifecycle; transient labels additionally require a live owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkflowNodeTraceState {
    /// A durable admission without a proven terminal or current live owner.
    Incomplete,
    Pending,
    Running,
    Waiting {
        reason: rustx_types::runtime::workflow::read_model::WorkflowWait,
    },
    Draining,
    Settled {
        outcome: rustx_types::runtime::workflow::WorkflowExecutionOutcome,
    },
}

/// Actual admitted nodes at one immutable Journal cut, not the program's nodes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct WorkflowTraceNode {
    pub id: String,
    pub instance: rustx_types::runtime::workflow::WorkflowNodeInstance,
    pub kind: Option<rustx_types::runtime::workflow::read_model::WorkflowNodeKind>,
    pub state: WorkflowNodeTraceState,
    pub timing: crate::observation::trace::TraceTiming,
    pub input: Option<crate::observation::trace::TraceFieldSource>,
    pub output: Option<crate::observation::trace::TraceFieldSource>,
    /// Schema in the originating request’s frozen catalog for this Tool node.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub definition: Option<crate::observation::trace::TraceFieldSource>,
    pub input_preview: Option<String>,
    pub output_preview: Option<String>,
    pub input_omitted: bool,
    pub output_omitted: bool,
    /// Exact admission identity retained at this cut; grants no child access.
    pub child: Option<rustx_types::runtime::identity::SubagentId>,
    /// Present only after the same concrete visit's ownership fact commits.
    pub child_agent_id: Option<rustx_types::runtime::identity::AgentId>,
}
#[derive(Debug, Clone)]
pub struct WorkflowTraceNodes {
    pub revision: u64,
    pub run_id: rustx_types::runtime::workflow::WorkflowRunId,
    pub workflow_id: rustx_types::runtime::workflow::WorkflowId,
    pub parent_sequence: Option<u64>,
    pub total: u64,
    pub nodes: Vec<WorkflowTraceNode>,
    pub next_offset: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ObservationReadCut {
    pub read: super::reading::ConversationReadCut,
    pub ledger_through: u64,
    pub transcript_total: u64,
    pub surface_revision: SurfaceRevision,
    pub inherited_through: super::TranscriptCursor,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MessageHeader {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inbound: Option<transcript::RuntimeClientInboundReceipt>,
    pub deliveries: Option<crate::observation::delivery::RuntimeClientDeliveryHead>,
    pub tool_calls: Vec<crate::observation::tool::ForegroundToolExecution>,
    pub transcript_cursor: Option<super::TranscriptCursor>,
    /// Exact inline identity only while its complete UTF-8 representation fits 256 bytes.
    pub identity: Option<MessageId>,
    pub locator: Option<rustx_types::observation::content::CanonicalContentLocator>,
    /// None while durably accepted inbound has not entered the canonical Ledger.
    pub ledger_position: Option<u64>,
    pub role: String,
    pub source_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer: Option<transcript::RuntimeClientPeer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<rustx_types::runtime::identity::AgentId>,
    /// Native eligible opening input; derived at canonical commit, never from preview text.
    pub opening_prompt: bool,
    pub human_activity_at: Option<chrono::DateTime<chrono::Utc>>,
    pub opening_preview: Option<String>,
    /// A text/refusal block contains a non-whitespace character.
    pub has_text_preview: bool,
    /// Exact semantic family, including deferred Compaction/Goal/Context metadata.
    pub kind: String,
    pub block_count: u64,
    pub tool_call_count: u64,
    pub display: Option<MessageBlock>,
    pub content: Vec<ContentBinding>,
    pub collections: Vec<CollectionFrontier>,
    pub deferred: bool,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageHeaderPage {
    pub cut: ObservationReadCut,
    pub total: u64,
    /// Zero-based canonical commit-order offset, independent of Surface membership.
    pub offset: u64,
    pub headers: Vec<MessageHeader>,
    pub next_offset: Option<u64>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptHeader {
    pub tool_calls: Vec<crate::observation::tool::ForegroundToolExecution>,
    pub cursor: super::TranscriptCursor,
    pub reference_kind: String,
    pub reference_id: String,
    pub message: Option<MessageHeader>,
    pub display: Option<RuntimeClientTranscriptEntry>,
    pub content: Vec<ContentBinding>,
    pub collections: Vec<CollectionFrontier>,
    pub deferred: bool,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptHeaderPage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_recovery: Option<std::sync::Arc<model_recovery::ModelRecoveryView>>,
    pub cut: ObservationReadCut,
    pub total: u64,
    pub headers: Vec<TranscriptHeader>,
    pub next_cursor: Option<super::TranscriptCursor>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MessageBlockHeader {
    pub block_index: rustx_types::message::types::ContentBlockIndex,
    pub kind: String,
    pub value: Option<serde_json::Value>,
    pub content: Vec<ContentBinding>,
    pub deferred: bool,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageBlockHeaderPage {
    pub cut: ObservationReadCut,
    pub message_id: Option<MessageId>,
    pub locator: rustx_types::observation::content::CanonicalContentLocator,
    pub total: u64,
    pub offset: u64,
    pub headers: Vec<MessageBlockHeader>,
    pub next_offset: Option<u64>,
}

/// Finite ownership discriminator copied from the authoritative physical fact.
/// Full request identities remain in the indexed original Journal fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestOwnerKind {
    Agent,
    Auxiliary,
}

impl From<&crate::model::snapshot::ModelRequestOwner> for RequestOwnerKind {
    fn from(owner: &crate::model::snapshot::ModelRequestOwner) -> Self {
        match owner {
            crate::model::snapshot::ModelRequestOwner::Agent { .. } => Self::Agent,
            crate::model::snapshot::ModelRequestOwner::Auxiliary { .. } => Self::Auxiliary,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObservationEventHeader {
    pub sequence: u64,
    pub event_id: Option<rustx_types::runtime::identity::EventId>,
    pub event_kind: String,
    pub attempt_id: Option<rustx_types::runtime::identity::AttemptId>,
    pub turn_id: Option<rustx_types::runtime::identity::TurnId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<RequestOwnerKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auxiliary_call_id: Option<rustx_types::runtime::identity::AuxiliaryCallId>,
    pub display: Option<rustx_types::events::types::RuntimeEventEnvelope>,
    pub witness: Option<ObservationEventWitness>,
    pub deferred: bool,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObservationEventField {
    pub path: Vec<String>,
    pub encoded_bytes: u64,
    pub children: u64,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObservationEventWitness {
    #[serde(skip)]
    pub entry_position: Option<u64>,
    /// Exact native Compaction reading, including explicit absence; independent of body layout.
    pub occupancy: Option<OccupancyObservation>,
    /// Same-J native anchor total; absence explicitly denotes unavailable derived evidence.
    pub trace_total: Option<u64>,
    pub source_unavailable: bool,
    pub sequence: u64,
    pub transcript_cursor: Option<super::TranscriptCursor>,
    pub event_id: Option<rustx_types::runtime::identity::EventId>,
    pub attempt_id: Option<rustx_types::runtime::identity::AttemptId>,
    pub turn_id: Option<rustx_types::runtime::identity::TurnId>,
    /// Explicit physical-request owner captured from the committing fact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<RequestOwnerKind>,
    /// Explicit auxiliary Call identity for Call and auxiliary request facts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auxiliary_call_id: Option<rustx_types::runtime::identity::AuxiliaryCallId>,
    pub timestamp: chrono::DateTime<chrono::Utc>,
    pub event_kind: String,
    pub tool_occurrence: Option<rustx_types::events::types::ToolObservationOccurrence>,
    /// Highest canonical ledger position required by the Journal fact.
    pub canonical_ledger_position: Option<u64>,
    pub value: serde_json::Value,
    pub fields: Vec<ObservationEventField>,
    pub deferred: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OccupancyObservation {
    /// Finite head captured with this original Completed J, before publication.
    pub projection_head: crate::observation::head::RuntimeClientProjectionHeadView,
    pub compaction: crate::observation::head::RuntimeClientCompactionView,
    pub value: Option<crate::observation::occupancy::RuntimeClientContextOccupancy>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ToolAssociationHeader {
    pub block_index: rustx_types::message::types::ContentBlockIndex,
    pub call_id: Option<rustx_types::runtime::identity::ToolCallId>,
    pub tool_id: Option<rustx_types::runtime::identity::ToolId>,
    pub call: MessageBlockHeader,
    pub result: Option<MessageHeader>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolAssociationHeaderPage {
    pub cut: ObservationReadCut,
    pub message_id: Option<MessageId>,
    pub locator: rustx_types::observation::content::CanonicalContentLocator,
    pub total: u64,
    pub offset: u64,
    pub headers: Vec<ToolAssociationHeader>,
    pub next_offset: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeToolResultHeader {
    pub result: rustx_types::tools::types::ToolExecutionResult,
    pub result_deferred: bool,
    pub content_total: u64,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeToolObservationHeader {
    pub code_mode: Option<code_mode::CodeModeObservation>,
    pub name: String,
    pub arguments_json: Option<String>,
    pub committed_result: Option<NativeToolResultHeader>,
    pub association: ToolAssociationHeader,
    pub started: Option<ObservationEventWitness>,
    pub terminal: Option<ObservationEventWitness>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeToolObservationPage {
    pub cut: ObservationReadCut,
    pub message_id: Option<MessageId>,
    pub locator: rustx_types::observation::content::CanonicalContentLocator,
    pub total: u64,
    pub offset: u64,
    pub headers: Vec<NativeToolObservationHeader>,
    pub next_offset: Option<u64>,
}

/// One immutable delivery with its resolved ledger or journal owner.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeFileDelivery {
    pub cut: ObservationReadCut,
    pub locator: rustx_types::observation::content::CanonicalContentLocator,
    pub index: u64,
    pub file: rustx_types::tools::session_files::SessionFileReference,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObservationWindow {
    pub cut: ObservationReadCut,
    pub page: TranscriptHeaderPage,
    pub newer_cursor: Option<super::TranscriptCursor>,
    pub target: Option<crate::observation::turn::ObservedTurnIdentity>,
    pub target_cursor: Option<super::TranscriptCursor>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingHeader {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<rustx_types::message::types::ProducerDelivery>,
    pub sequence: u64,
    pub revision: u64,
    pub message: MessageHeader,
    /// Original public app-server input id. Present only when this row's
    /// durable correlation is `app-server:<id>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_id: Option<String>,
}

/// Invert durable correlation `app-server:<id>` into the original public input id.
///
/// Any other correlation, including a longer prefix or a suffix outside the
/// public id grammar, projects nothing. This is not inferred from message
/// identity, request identity, or preview text.
#[must_use]
pub fn app_server_input_id(correlation: Option<&str>) -> Option<String> {
    let id = correlation?.strip_prefix("app-server:")?;
    crate::inbox::valid_public_input_id(id).then(|| id.to_owned())
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingPosition {
    AfterSequence(u64),
    FollowupOffset(u64),
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingHeaderPage {
    pub cut: super::reading::ConversationReadCut,
    pub total: u64,
    pub headers: Vec<PendingHeader>,
    /// Exclusive inbound sequence or next Followup rank, according to the request.
    pub next_offset: Option<u64>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservationValueChunk {
    pub bytes: Vec<u8>,
    pub end_offset: u64,
    pub readable_end: u64,
    pub next_offset: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AttemptMemberCounts {
    pub message_count: u64,
    pub tool_call_count: u64,
    pub first_cursor: Option<super::TranscriptCursor>,
    pub final_message_id: Option<MessageId>,
    pub final_message_locator: Option<rustx_types::observation::content::CanonicalContentLocator>,
    pub final_message_id_deferred: bool,
    pub final_message_id_source: Option<rustx_types::observation::content::ContentRef>,
    /// Proven by the original successful terminal or inherited response, never C alone.
    pub completed_response: bool,
    pub process: Option<MemberProcessHeader>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemberProcessHeader {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancellation_reason: Option<rustx_types::runtime::types::CancellationReason>,
    pub conversation_id: rustx_types::runtime::identity::ConversationId,
    pub attempt_id: Option<rustx_types::runtime::identity::AttemptId>,
    pub attempt_id_source: Option<crate::observation::turn::AttemptIdentitySource>,
    pub event_id: Option<rustx_types::runtime::identity::EventId>,
    pub outcome: super::reading::TurnProcessOutcome,
    pub started_at: Option<chrono::DateTime<chrono::Utc>>,
    pub ended_at: Option<chrono::DateTime<chrono::Utc>>,
    pub native_start: Option<u64>,
    pub native_terminal: Option<u64>,
    pub owner_anchor: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AttemptExecutionSummary {
    pub failure: Option<crate::observation::failure::RuntimeClientAttemptFailure>,
    pub failure_deferred: bool,
    pub failure_readable_end: u64,
    pub started_at: Option<chrono::DateTime<chrono::Utc>>,
    pub ended_at: Option<chrono::DateTime<chrono::Utc>>,
    pub terminal_event_id: Option<rustx_types::runtime::identity::EventId>,
    pub terminal_sequence: Option<u64>,
    pub terminal_kind: Option<String>,
    pub finish_reason: Option<rustx_types::model::finish::ModelFinishReason>,
    pub finish_reason_deferred: bool,
    pub finish_reason_sequence: Option<u64>,
    pub closing_message_id: Option<MessageId>,
    pub closing_ledger_position: Option<u64>,
    pub closing_identity_sequence: Option<u64>,
    pub last_request_id: Option<rustx_types::runtime::identity::RequestId>,
    pub last_request_sequence: Option<u64>,
    pub last_request_id_source: Option<crate::observation::tool::JournalFieldRef>,
    pub requests: u64,
    pub reports: u64,
    pub usage: Option<rustx_types::model::types::ModelUsage>,
    pub timing: Option<super::response::CompletedResponseTiming>,
    pub models: Vec<String>,
    pub models_total: u64,
    pub models_next_offset: Option<u64>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttemptModelName {
    pub ordinal: u64,
    pub request_id: Option<rustx_types::runtime::identity::RequestId>,
    pub request_id_source: Option<crate::observation::tool::JournalFieldRef>,
    pub source_sequence: u64,
    pub encoded_bytes: u64,
    pub value: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttemptModelNamePage {
    pub total: u64,
    pub offset: u64,
    pub names: Vec<AttemptModelName>,
    pub next_offset: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ResponseIdentitySource {
    Attempt {
        sequence: u64,
    },
    Inherited {
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        ordinal: u64,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResponseIdentityField {
    pub path: Vec<String>,
    pub readable_end: u64,
}

/// Finite inherited display evidence. Full lineage provenance remains immutable
/// native authority; selected membership is bounded by the caller's header page.
#[cfg(any(test, feature = "test-hooks"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InheritedObservation {
    pub turns: Vec<super::reading::TurnReadingProvenance>,
    pub responses: Vec<InheritedResponseHeader>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InheritedResponseHeader {
    pub ordinal: u64,
    pub response: InheritedResponseSummary,
    pub models_total: u64,
    pub models_next_offset: Option<u64>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InheritedResponseSummary {
    pub process_message_ids: Vec<MessageId>,
    pub closing_message_id: Option<MessageId>,
    pub closing_ledger_position: u64,
    pub retry_message_id: Option<MessageId>,
    pub retry_ledger_position: Option<u64>,
    pub origin: InheritedResponseOrigin,
    pub completed_at: chrono::DateTime<chrono::Utc>,
    pub usage: Option<rustx_types::model::types::ModelUsage>,
    pub timing: Option<super::response::CompletedResponseTiming>,
    pub models: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InheritedResponseOrigin {
    pub conversation_id: rustx_types::runtime::identity::ConversationId,
    pub attempt_id: Option<rustx_types::runtime::identity::AttemptId>,
    pub attempt_id_source: Option<crate::observation::turn::AttemptIdentitySource>,
    pub closing_message_id: Option<MessageId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InheritedModelName {
    pub ordinal: u64,
    pub encoded_bytes: u64,
    pub value: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InheritedModelPage {
    pub total: u64,
    pub offset: u64,
    pub names: Vec<InheritedModelName>,
    pub next_offset: Option<u64>,
}

/// Bounded Trace presentation. Exact field sizes belong to the full inspection.
pub struct RequestPreview {
    pub value: serde_json::Value,
    pub messages: CollectionFrontier,
    pub deferred: bool,
}

/// One immutable allowlisted request inspection field at its native start cut.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestObservationHeader {
    pub request_id: Option<rustx_types::runtime::identity::RequestId>,
    pub started_sequence: u64,
    pub value: serde_json::Value,
    pub content: Vec<ContentBinding>,
    pub collections: Vec<CollectionFrontier>,
    pub encoded_bytes: u64,
    pub children_total: u64,
    pub deferred: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestObservationField {
    pub path: Vec<String>,
    pub key: Option<RequestObservationKey>,
    pub value: serde_json::Value,
    pub content: Vec<ContentBinding>,
    pub collections: Vec<CollectionFrontier>,
    pub encoded_bytes: u64,
    pub children_total: u64,
    pub deferred: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestObservationKey {
    pub path: Vec<String>,
    pub preview: String,
    pub encoded_bytes: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestObservationPage {
    pub total: u64,
    pub offset: u64,
    pub fields: Vec<RequestObservationField>,
    pub next_offset: Option<u64>,
}

/// Exact provider-request outcome at native J. Missing terminal evidence stays
/// absent; an immutable frozen request source alone proves no outcome.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestObservationOutcome {
    pub terminal_sequence: u64,
    pub event_id: Option<rustx_types::runtime::identity::EventId>,
    pub usage: Option<rustx_types::model::types::ModelUsage>,
    pub failure: Option<crate::observation::trace::TraceRequestFailure>,
    pub generation: Option<crate::observation::trace::TraceGeneration>,
    pub failure_deferred: bool,
    pub encoded_bytes: u64,
}

/// Read-only native Surface append index; Compaction ownership is unchanged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurfaceBoundaryHeader {
    pub surface_revision: rustx_conversation::SurfaceRevision,
    pub header: MessageHeader,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurfaceBoundaryHeaderPage {
    pub through: rustx_conversation::SurfaceRevision,
    pub total: u64,
    pub boundaries: Vec<SurfaceBoundaryHeader>,
    pub next_offset: Option<u64>,
}

/// Ephemeral read-only receipt of one existing native atomic write. It carries
/// no client cursor, acknowledgement, or independently mutable execution state.
#[derive(Debug, Clone)]
pub struct NativeObservationBatch {
    pub trace_total: Option<u64>,
    /// Same-transaction pending publication owned by a registry terminal family.
    pub pending: Option<std::sync::Arc<super::inbox::PendingObservationReceipt>>,
    pub source_unavailable: bool,
    /// Existing normalized client failure policy, never a raw provider error.
    pub failure: Option<crate::observation::failure::RuntimeClientAttemptFailure>,
    pub failure_deferred: bool,
    pub failure_readable_end: u64,
    pub failure_sequence: Option<u64>,
    pub finish_reason_deferred: bool,
    pub finish_reason: Option<NativeObservationFieldRef>,
    pub read_cut: ObservationReadCut,
    pub journal_range: Option<(u64, u64)>,
    pub canonical: Option<std::sync::Arc<super::CanonicalObservationBatch>>,
    pub transition: NativeObservationTransition,
}

/// Exact selected public metadata at the existing native Journal source.
#[derive(Debug, Clone)]
pub struct NativeObservationFieldRef {
    pub sequence: u64,
    pub path: Vec<String>,
    pub encoded_bytes: u64,
}

/// The closed atomic families produced by the existing runtime write owners.
/// Growing histories are represented by their native source frontiers, never
/// by a capped list pretending to be the complete sequence of semantic facts.
#[derive(Debug, Clone)]
pub enum NativeObservationTransition {
    Single(ObservationEventWitness),
    /// Attempt admission and its first logical turn share one native commit.
    AttemptFirstTurn {
        attempt: Box<ObservationEventWitness>,
        turn: Box<ObservationEventWitness>,
    },
    RequestStart {
        statuses: Vec<crate::observation::status::AgentStatusView>,
        started: ObservationEventWitness,
        /// Finite native source head; all contribution rows remain indexed at J.
        contributions: Vec<ObservationEventWitness>,
        contribution_total: u64,
    },
    Adoption(ObservationEventWitness),
    ToolResults {
        /// The foreground window is the first 32 native Tool occurrence ordinals.
        loaded_results: Vec<NativeToolResultCommit>,
        tool_result_count: u64,
    },
    Compaction(ObservationEventWitness),
    /// Workflow terminal and its one native output commit share a transaction.
    WorkflowTerminal {
        terminal: Box<ObservationEventWitness>,
        output: Box<ObservationEventWitness>,
    },
    /// One accepted model output and its optional no-tool boundary share one
    /// native transaction and become visible together at its final Journal fact.
    ModelTurnSettlement {
        provider: Box<ObservationEventWitness>,
        canonical: Box<ObservationEventWitness>,
        assistant: std::sync::Arc<super::CanonicalObservationBatch>,
        boundary: Option<ModelTurnObservationBoundary>,
    },
}

/// The existing no-tool boundary either finishes the Attempt or adopts pending
/// input. Its fixed shape never substitutes a capped list for growing history.
#[derive(Debug, Clone)]
pub enum ModelTurnObservationBoundary {
    PendingHooks {
        turn: Box<ObservationEventWitness>,
    },
    Completed {
        turn: Box<ObservationEventWitness>,
        attempt: Box<ObservationEventWitness>,
    },
    Adopted {
        turn: Box<ObservationEventWitness>,
        adoption: Box<ObservationEventWitness>,
        canonical: std::sync::Arc<super::CanonicalObservationBatch>,
    },
}

/// A complete finite terminal fact for one loaded native Tool occurrence.
/// Original results and diagnostics stay at the existing canonical sources.
#[derive(Debug, Clone)]
pub struct NativeToolResultCommit {
    pub occurrence: rustx_types::events::types::ToolObservationOccurrence,
    pub result_ledger_position: u64,
    pub content_total: u64,
    pub result_deferred: bool,
    /// Positive native status/duration/exit/truncation summary, with deferred bodies.
    pub result: rustx_types::tools::types::ToolExecutionResult,
    /// Canonical metadata includes the exact original status and diagnostics.
    pub metadata: rustx_types::observation::content::ContentRef,
    pub content: Vec<ContentBinding>,
}

#[cfg(any(test, feature = "test-hooks"))]
/// Native-batch reads for the envelope's opaque ephemeral carrier. Only the
/// committing store's tests and in-process observers read back the concrete
/// batch; the envelope itself never interprets it.
pub trait EnvelopeNativeObservation {
    /// The packed native observation batch.
    fn native_batch(&self) -> Option<&NativeObservationBatch>;
    /// The packed native batch `Arc`, preserving pointer identity.
    fn native_arc(&self) -> Option<std::sync::Arc<NativeObservationBatch>>;
}

#[cfg(any(test, feature = "test-hooks"))]
impl EnvelopeNativeObservation for Option<rustx_types::events::types::EphemeralObservation> {
    fn native_batch(&self) -> Option<&NativeObservationBatch> {
        self.as_ref()?.get::<NativeObservationBatch>()
    }

    fn native_arc(&self) -> Option<std::sync::Arc<NativeObservationBatch>> {
        self.as_ref()?.as_arc::<NativeObservationBatch>()
    }
}

#[cfg(test)]
mod tests {
    use super::app_server_input_id;

    #[test]
    fn public_input_id_is_only_the_app_server_correlation_suffix() {
        assert_eq!(app_server_input_id(None), None);
        assert_eq!(
            app_server_input_id(Some("app-server:send-1")).as_deref(),
            Some("send-1")
        );
        assert_eq!(
            app_server_input_id(Some("app-server:Ab_9-Z")).as_deref(),
            Some("Ab_9-Z")
        );
        assert_eq!(app_server_input_id(Some("app-server:")), None);
        assert_eq!(app_server_input_id(Some("app-server:bad/id")), None);
        assert_eq!(app_server_input_id(Some("app-server:has:colon")), None);
        assert_eq!(
            app_server_input_id(Some(&format!("app-server:{}", "a".repeat(65)))),
            None
        );
        assert_eq!(app_server_input_id(Some("scheduler:send-1")), None);
        assert_eq!(app_server_input_id(Some("subagent-terminal:send-1")), None);
        assert_eq!(app_server_input_id(Some("not-app-server:send-1")), None);
    }
}

//! Finite Trace records, independent lifecycle updates and original field evidence.
//! Selected detail is read through the advertised native bounded readers.
//! These display carriers are never execution or recovery authority.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::bounds::{TraceJson, TracePreview, TraceText};
use rustx_types::model::error::ModelErrorKind;
use rustx_types::model::types::ModelUsage;
use rustx_types::runtime::identity::{
    ArtifactId, AttemptId, CertifiedExtensionIdentity, ConversationId, MessageId, RequestId,
    ToolCallId, ToolId, TurnId,
};

/// Opaque Trace-only exclusive boundary, valid only in its conversation.
///
/// It is not a live cursor, a transcript cursor, an Event Journal sequence,
/// a Request ID, or an artifact ID. Clients order by it and page with it;
/// they never parse it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct TraceCursor(pub String);

impl TraceCursor {
    #[must_use]
    pub fn at(sequence: u64) -> Self {
        Self(format!("trace:{sequence}"))
    }

    pub fn sequence(&self) -> Result<u64, crate::ConversationStoreError> {
        self.0
            .strip_prefix("trace:")
            .and_then(|value| value.parse().ok())
            .filter(|value| i64::try_from(*value).is_ok())
            .ok_or_else(|| {
                crate::ConversationStoreError::InvalidReference("invalid Trace cursor".into())
            })
    }
}

/// One finite page of bounded summary records, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TracePage {
    pub read_cut: Option<crate::observation::cut::CheckpointReadCut>,
    /// Current-cut repairs for explicitly requested loaded identities.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub updates: Vec<TraceLifecycle>,
    pub records: Vec<TraceRecord>,
    /// Cuts owned by records that belong to an ancestor segment. A record not
    /// named here resolves through `read_cut`.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub record_cuts: std::collections::BTreeMap<String, crate::observation::cut::CheckpointReadCut>,
    pub next_cursor: Option<TraceCursor>,
}

/// The original bounded reader that owns one deferred Trace field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum TraceFieldSource {
    Value {
        field: TraceFieldKind,
        domain: String,
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        item_offset: u64,
        path: Vec<String>,
        encoded_bytes: u64,
    },
    Content {
        field: TraceFieldKind,
        binding: crate::observation::cut::ContentBinding,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TraceFieldKind {
    HookInput,
    HookOutcome,
    HookStdout,
    HookStderr,
    HookMcpArguments,
    HookMcpReply,
    RequestId,
    ProvisionalMessageId,
    Provenance,
    Model,
    StepId,
    CallId,
    ToolId,
    Name,
    Arguments,
    Definition,
    NativeId,
    MessageId,
    Result,
    Failure,
}

/// Server-resolved native grouping of one record.
///
/// `TurnId` is the logical model step inside an Attempt. An actual request
/// retry never allocates a new step, so retries of one step group together.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceLocation {
    pub attempt_id: Option<AttemptId>,
    pub attempt_id_source: Option<crate::observation::turn::AttemptIdentitySource>,
    pub step_id: Option<TurnId>,
    pub step_id_source: Option<TraceFieldSource>,
}

/// The closed record vocabulary of the ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TraceKind {
    Hook,
    Attempt,
    Step,
    /// Canonical inbound accepted as a turn this conversation owes an answer for.
    User,
    /// Adopted input from runtime, Agent or mixed sources; never a human row.
    Context,
    Request,
    Assistant,
    Tool,
    Compaction,
    Background,
    Subagent,
    Workflow,
    Interaction,
    /// A Session configuration commit between Attempts. It owns no Attempt;
    /// the first request that used it shows that in its own request state.
    Configuration,
}

/// The closed lifecycle vocabulary.
///
/// `Incomplete` is the truthful answer whenever no terminal fact exists and
/// no current runtime projection positively proves activity. It is never
/// upgraded by the absence of evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TraceState {
    Incomplete,
    Running,
    Pending,
    Cancelling,
    Settling,
    Waiting,
    Completed,
    Failed,
    Cancelled,
    Skipped,
    TimedOut,
    Limited,
    Denied,
    OutcomeUnknown,
    Interrupted,
}

/// Two authoritative instants, or fewer.
///
/// `duration_ms` exists exactly when both endpoints do. Receipt time, render
/// time and reconnect time are never endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceTiming {
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub duration_ms: Option<u64>,
}

/// Derived generation metrics for one actual request.
///
/// Every field is `None` unless its authoritative endpoints exist. A missing
/// metric states that rustX did not observe what the metric measures.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceGeneration {
    /// Request-relative monotonic phase positions, only with a native clock bridge.
    pub timeline: Option<TraceGenerationTimeline>,
    /// Milliseconds from the request's dispatch frontier to its first output.
    pub ttft_ms: Option<u64>,
    /// Milliseconds from the first output to the provider terminal.
    pub generation_ms: Option<u64>,
    /// Milliseconds from the dispatch frontier to the provider terminal.
    pub terminal_ms: u64,
    /// Output tokens per second, present only when usage and both decode
    /// endpoints exist and the decode span is measurable.
    pub output_tokens_per_second: Option<f64>,
}

/// All offsets share the paired durable request-start origin. The browser must
/// not stretch them to fit the independently recorded Journal wall duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceGenerationTimeline {
    pub dispatch_ms: u64,
    pub first_output_ms: Option<u64>,
    pub last_output_ms: Option<u64>,
    pub terminal_ms: u64,
}

/// Safe reference to the existing native artifact carrier, never a path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceArtifact {
    pub artifact_id: ArtifactId,
    pub image: bool,
    pub name: Option<String>,
    pub mime_type: Option<String>,
}

/// One canonical `ToolCall` the model proposed.
///
/// A proposal proves that the generation assembled a call. It never proves
/// that execution started: a started Tool record is separate evidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceToolCall {
    pub call_id: Option<ToolCallId>,
    pub tool_id: Option<ToolId>,
    pub name: Option<String>,
    pub occurrence: crate::observation::tool::RuntimeClientToolOccurrence,
    pub fields: Vec<TraceFieldSource>,
}

/// How one actual request's frozen System Prompt relates to its predecessor.
///
/// The relationship is request-relative and resolved from native durable
/// authority, never from the records a client happens to have loaded. A page
/// that begins in the middle of history therefore reports exactly what a page
/// containing the predecessor would.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TraceSystemPromptState {
    /// Native authority proves no earlier actual request exists in this
    /// conversation. A `retry_number` of zero alone never proves this.
    Initial,
    /// The nearest preceding actual request froze a different prompt.
    Changed,
    /// The nearest preceding actual request froze the identical prompt.
    Unchanged,
    /// A predecessor exists, but the projection could not establish its
    /// frozen prompt at this read cut. It is never used to hide a durable
    /// read failure, which is propagated as an error instead.
    PreviousUnavailable,
}

/// Bounded System Prompt presentation for one actual request.
///
/// The complete prompt is deliberately absent: a page of 32 requests would
/// otherwise carry 32 complete system prompts. The exact historical value
/// stays in [`TraceRequestDetail::effective_system_prompt`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceSystemPromptPresentation {
    pub state: TraceSystemPromptState,
    /// One-line preview of the prompt this request introduced. Absent for
    /// `Unchanged`, where the preceding request's row already carries it.
    /// A present but empty preview records an empty historical prompt.
    pub preview: Option<TracePreview>,
}

/// The exact shared predecessor of the prompt and Tool catalog comparison.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "availability", rename_all = "snake_case", deny_unknown_fields)]
pub enum TraceRequestPredecessor {
    NotApplicable,
    Unavailable {
        request_id: Option<RequestId>,
        request_id_source: Option<TraceFieldSource>,
    },
    Available {
        request_id: Option<RequestId>,
        request_id_source: Option<TraceFieldSource>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum TraceRequestInputRelation {
    Reuse,
    Append { start_ordinal: u32 },
    Independent { reason: TraceIndependentInputReason },
}

impl Default for TraceRequestInputRelation {
    fn default() -> Self {
        Self::Independent {
            reason: TraceIndependentInputReason::Unconfirmed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TraceIndependentInputReason {
    First,
    HeaderChanged,
    InputShortened,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceCompactionAdoption {
    pub checkpoint_id: rustx_types::runtime::identity::CheckpointId,
    pub summary_ordinal: u32,
}

/// Complete frozen Tool definitions are compared before any display bounding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TraceToolCatalogState {
    Initial,
    Changed,
    Unchanged,
    PreviousUnavailable,
}

/// The closed presentation family of one admitted model-visible context fact.
///
/// This is a presentation vocabulary, not the internal `ContextKind` payload:
/// a complete `GoalSnapshot` or Agent Status generation metadata never enters
/// a pageable summary through it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TraceContextKind {
    HookContinuation,
    NativeEnvironment,
    GoalStatus,
    RuntimeToolObservation,
    ExtensionEnvironment,
    AgentStatus,
}

/// The exact native producer of one admitted request Context fact.
///
/// Request-scoped canonical Context has exactly one admission path — Context
/// Assembly — and that path derives exactly two provenances, so this
/// vocabulary is closed at two cases. The remaining `UserSource`
/// namespaces belong to other core-owned inbound paths and cannot reach
/// request Context; a snapshot identity that claimed one would be an
/// invariant violation, reported as such rather than widening this type.
///
/// A certified extension keeps its **exact** logical identity. A coarse
/// namespace would make two different extensions contributing the same
/// context family indistinguishable in Trace, which is precisely the
/// question a reader asks about extension-owned context. The identity is
/// assigned by rustX during admission; a contributor never supplies it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum TraceContextSource {
    /// rustX itself: native runtime observation, Goal and Agent Status.
    Runtime,
    /// One certified extension, named by its exact logical identity.
    CertifiedExtension {
        contributor: CertifiedExtensionIdentity,
    },
}

/// One canonical request Context fact introduced by one actual request.
///
/// Identity and order come from the immutable `RequestSnapshot`; content
/// comes from keyed Message Ledger reads. Neither the browser nor Trace
/// itself decides which request introduced a Context fact: the request that
/// committed the identity atomically with its own start did.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceContextPresentation {
    /// This Context also has an original emission record in the captured cut.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub emitted: bool,
    pub message_id: Option<MessageId>,
    pub locator: crate::observation::content::CanonicalContentLocator,
    pub fields: Vec<TraceFieldSource>,
    /// Exact producer from the committed accepted-contribution record.
    pub producer: rustx_types::runtime::identity::ContextContributorIdentity,
    pub context_kind: TraceContextKind,
    /// The exact native producer, copied from the canonical message's own
    /// `UserSource`. It is never inferred from the context family, the
    /// contributor list, the assembly generation, message order, text, or
    /// the current extension registry.
    pub source: TraceContextSource,
    pub preview: Option<TracePreview>,
    pub attachments: Vec<TraceArtifact>,
    pub truncated: bool,
}

impl TraceContextPresentation {
    pub fn from_canonical(
        canonical: crate::trace::TraceCanonicalSummary,
        producer: rustx_types::runtime::identity::ContextContributorIdentity,
        emitted: bool,
    ) -> Result<Self, crate::ConversationStoreError> {
        let source = match canonical.source {
            Some(rustx_types::message::types::UserSource::Runtime) => TraceContextSource::Runtime,
            Some(rustx_types::message::types::UserSource::Extension { contributor }) => {
                TraceContextSource::CertifiedExtension { contributor }
            }
            _ => {
                return Err(crate::ConversationStoreError::Storage(String::from(
                    "native accepted Context source differs",
                )));
            }
        };
        let context_kind = canonical.context_kind.ok_or_else(|| {
            crate::ConversationStoreError::Storage(String::from(
                "native accepted Context kind absent",
            ))
        })?;
        let truncated = canonical.truncated || canonical.attachments.len() > 4;
        Ok(Self {
            emitted,
            message_id: canonical.identity,
            locator: canonical.locator,
            fields: canonical.fields,
            producer,
            context_kind,
            source,
            preview: canonical.preview,
            attachments: canonical.attachments.into_iter().take(4).collect(),
            truncated,
        })
    }
}

/// Bounded request facts carried by a pageable summary row.
///
/// The historical request input — system prompt, reconstructed context, Tool
/// definitions — is deliberately absent. It lives in detail so a page of 32
/// requests does not carry 32 complete model contexts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceRequestSummary {
    pub accepted_message_locator: Option<crate::observation::content::CanonicalContentLocator>,
    pub request_id: Option<RequestId>,
    pub request_id_source: Option<TraceFieldSource>,
    /// Native actual-request ordinal within the logical step. Zero is the
    /// initial request; retry and recovery requests continue the sequence.
    /// It is read from the frozen snapshot, never inferred from timestamps.
    pub retry_number: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<rustx_types::model::catalog::ProviderId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_delay_ms: Option<u64>,
    pub assistant_message_id: Option<MessageId>,
    pub assistant_message_id_source: Option<TraceFieldSource>,
    /// Historical model, from the request's own immutable snapshot.
    pub model: Option<String>,
    pub model_source: Option<TraceFieldSource>,
    /// The exact preceding actual request's failure class, when recorded.
    pub previous_failure_kind: Option<ModelErrorKind>,
    pub failure_kind: Option<ModelErrorKind>,
    pub usage: Option<ModelUsage>,
    pub generation: Option<TraceGeneration>,
    /// Request-relative System Prompt presentation, resolved natively so the
    /// browser never compares request details to discover a prompt change.
    pub system_prompt: TraceSystemPromptPresentation,
    pub predecessor: TraceRequestPredecessor,
    pub input_relation: TraceRequestInputRelation,
    pub compaction_adoption: Option<TraceCompactionAdoption>,
    pub tool_catalog: TraceToolCatalogState,
    /// Canonical request Context this exact request introduced, in the order
    /// frozen by `RequestSnapshot.request_context_ids`. A retry or recovery
    /// request reuses admitted context and therefore introduces none.
    pub context_additions: Vec<TraceContextPresentation>,
    /// Whether the Context list was shortened by the Trace summary bound.
    pub context_truncated: bool,
    pub context_total: u64,
    pub context_domain: String,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub context_next_offset: Option<u64>,
}

/// Bounded Tool facts carried by a pageable summary row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceToolSummary {
    pub call_id: Option<ToolCallId>,
    pub tool_id: Option<ToolId>,
    pub occurrence: Option<crate::observation::tool::RuntimeClientToolOccurrence>,
    pub fields: Vec<TraceFieldSource>,
    /// Recorded model-facing name, when the canonical proposal is loadable.
    pub name: Option<String>,
    /// Bounded canonical arguments; absent only when the exact proposal is unavailable.
    pub arguments: Option<TracePreview>,
    /// Whether execution started, as proven by its own durable start fact.
    pub started: bool,
    /// Typed outcome class, present only once the execution settled.
    pub outcome: Option<TraceToolOutcome>,
    /// Bounded typed error or status detail from the canonical result.
    pub detail: Option<TracePreview>,
}

/// The closed canonical Tool outcome vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TraceToolOutcome {
    Success,
    Failed,
    Denied,
    Cancelled,
    TimedOut,
    OutcomeUnknown,
}

/// One bounded pageable ledger record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TraceCompactionOutcome {
    Committed,
    Failed,
    Cancelled,
    Skipped,
    Superseded,
    NoEffect,
}

/// Original admission and independently published lifecycle at this read cut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceCompaction {
    pub mode: rustx_types::context::operation::CompactionMode,
    pub status: Option<rustx_types::context::operation::CompactionOperationStatus>,
    pub outcome: Option<TraceCompactionOutcome>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceRecord {
    pub fields: Vec<TraceFieldSource>,
    pub collections: Vec<crate::observation::cut::CollectionFrontier>,
    /// Stable native Trace identity. Selection and detail reads use it, and
    /// it survives paging, prepending and reconnect for the same record.
    pub id: String,
    /// Ordering boundary of this read model; not an event cursor.
    pub position: TraceCursor,
    pub location: TraceLocation,
    pub kind: TraceKind,
    pub state: TraceState,
    pub timing: TraceTiming,
    /// One-line content preview, so a ledger row carries meaning rather than
    /// an identity alone.
    pub preview: Option<TracePreview>,
    /// Canonical Context delivered by this contribution emission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<TraceContextPresentation>,
    pub request: Option<TraceRequestSummary>,
    pub tool: Option<TraceToolSummary>,
    pub compaction: Option<TraceCompaction>,
    /// Canonical `ToolCall` proposals of an Assistant record, in block order.
    pub calls: Vec<TraceToolCall>,
    /// Exact native detached execution / Subagent / Workflow / interaction ID.
    pub native_id: Option<String>,
    pub agent_id: Option<rustx_types::runtime::identity::AgentId>,
    pub activation_id: Option<rustx_types::runtime::identity::SubagentId>,
    /// Frozen admission source; client controls never invent a model Tool call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_deadline: Option<rustx_types::runtime::workflow::WorkflowDeadline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_run_id: Option<rustx_types::runtime::workflow::WorkflowRunId>,
    pub activation_origin: Option<rustx_types::runtime::subagent::AgentActivationOrigin>,
    /// The exact outer `ToolCall` this Tool-owned domain record belongs to,
    /// copied from the native start fact. It is presentation and navigation
    /// correlation only: it confers no lifecycle, ownership, settlement or
    /// cancellation authority, and it is never resolved from a Tool name, a
    /// timestamp, row adjacency or the loaded page.
    pub originating_tool_call_id: Option<ToolCallId>,
    /// Canonical accepted message; publication without acceptance is absent.
    pub message_id: Option<MessageId>,
    pub attachments: Vec<TraceArtifact>,
    /// The committed change of a `configuration` record, as recorded.
    pub configuration: Option<rustx_types::runtime::configuration_commit::ConfigurationChange>,
    /// The exact effective instructions that `configuration` record's commit
    /// installed, read through `content_read` whether or not a request used
    /// them.
    pub configuration_instructions: Option<crate::observation::content::ContentRef>,
    /// The JSON catalog of the Tools and Skills that commit affected, before
    /// and after.
    pub configuration_catalog: Option<crate::observation::content::ContentRef>,
    /// Whether this record has heavy detail available for inspection.
    pub has_detail: bool,
    pub truncated: bool,
}

/// Refresh of an already loaded record, resolved at the server's snapshot cut.
///
/// Mutable lifecycle and resolved native location travel here. Immutable historical input is
/// never repeated, because it cannot have changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceLifecycle {
    pub fields: Vec<TraceFieldSource>,
    pub collections: Vec<crate::observation::cut::CollectionFrontier>,
    pub id: String,
    /// Current native ownership, including an idle input's answering Attempt.
    pub location: TraceLocation,
    pub state: TraceState,
    pub timing: TraceTiming,
    pub request: Option<TraceRequestOutcome>,
    pub tool: Option<TraceToolOutcomeUpdate>,
    pub compaction: Option<TraceCompaction>,
    pub message_id: Option<MessageId>,
    pub attachments: Vec<TraceArtifact>,
    pub truncated: bool,
}

/// Mutable request outcome only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceRequestOutcome {
    pub failure_kind: Option<ModelErrorKind>,
    pub usage: Option<ModelUsage>,
    pub generation: Option<TraceGeneration>,
}

/// Mutable Tool outcome only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceToolOutcomeUpdate {
    pub started: bool,
    pub outcome: Option<TraceToolOutcome>,
    pub detail: Option<TracePreview>,
}

/// Heavy inspection detail for one exact record identity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceDetail {
    /// Historical projection content, distinct from committed execution messages.
    pub projected_messages: Vec<TraceRequestMessage>,
    /// Echoes the requested identity so a late reply can be fenced.
    pub id: String,
    pub kind: TraceKind,
    pub request: Option<TraceRequestDetail>,
    pub tool: Option<TraceToolDetail>,
    /// Canonical messages in native order (an adoption can contain a batch).
    pub messages: Vec<TraceMessageDetail>,
    pub truncated: bool,
}

/// The exact historical request, reconstructed from frozen native authority.
///
/// Every value comes from this request's own immutable Request Snapshot and
/// the historical Conversation Surface revision it froze. Current model
/// configuration, the current tool catalog and the current system prompt are
/// never consulted, so a request reopened after the Session was reconfigured
/// still shows what was actually sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)]
pub struct TraceRequestDetail {
    /// Frozen physical/request coordinates and provider correlation labels.
    pub tool_associations: Vec<crate::model::occurrence::ActualRequestToolAssociation>,
    pub tool_associations_truncated: bool,
    pub provider_id: Option<rustx_types::model::catalog::ProviderId>,
    pub max_retries: Option<u32>,
    pub retry_delay_ms: Option<u64>,
    /// Typed historical context, never the current domain projection.
    pub contributions: Vec<TraceContributionMetadata>,
    pub hook_context: Vec<rustx_types::model::input::HookContextRecord>,
    pub request_id: RequestId,
    pub attempt_id: AttemptId,
    pub step_id: TurnId,
    pub retry_number: u32,
    pub assistant_message_id: MessageId,
    pub model: String,
    pub protocol: String,
    pub max_output_tokens: u32,
    pub context_window_tokens: u64,
    pub profile: Option<String>,
    /// Allowlisted provider-neutral sampling options; see the options
    /// allowlist for exactly which keys may appear.
    pub options: Vec<TraceRequestOption>,
    /// How many configured request parameters were outside the allowlist.
    /// Their names are not disclosed; the count keeps the omission visible.
    pub omitted_option_count: usize,
    /// Frozen structured output and continuation scope for this request.
    pub input_header: TraceInputHeader,
    pub effective_system_prompt: TraceText,
    pub predecessor: TraceRequestPredecessor,
    /// Absent for no predecessor or unavailable content; empty is a real value.
    pub previous_system_prompt: Option<TraceText>,
    /// The reconstructed provider-neutral request context, in wire order.
    pub messages: Vec<TraceRequestMessage>,
    pub messages_truncated: bool,
    /// The exact historical Tool definitions this request carried.
    pub tools: Vec<TraceToolDefinition>,
    pub tools_truncated: bool,
    pub usage: Option<ModelUsage>,
    pub failure: Option<TraceRequestFailure>,
    pub generation: Option<TraceGeneration>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceInputHeader {
    pub response_schema: Option<TraceResponseSchema>,
    pub continuation: Option<TraceInputContinuation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceResponseSchema {
    pub name: String,
    pub schema: serde_json::Value,
    pub max_output_bytes: usize,
    pub strategy: rustx_types::model::structured::StructuredOutputStrategy,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceInputContinuation {
    pub source_request_id: Option<RequestId>,
}

/// The exact producer and typed data accepted for one historical request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceContributionMetadata {
    pub message_id: MessageId,
    pub producer: rustx_types::runtime::identity::ContextContributorIdentity,
    pub metadata: rustx_types::message::types::ContextKind,
    pub presentation: Option<TraceContributionPresentation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub enum TraceContributionPresentation {
    AgentStatus(crate::observation::status::AgentStatusView),
}

/// One allowlisted provider-neutral request option.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceRequestOption {
    pub name: String,
    pub value: TraceJson,
}

/// The terminal failure of one actual request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceRequestFailure {
    pub kind: ModelErrorKind,
    pub message: TraceText,
}

/// The role of one reconstructed request item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TraceMessageRole {
    User,
    Assistant,
    Tool,
}

/// Input provenance is not execution ownership. Derived bodies have no canonical identity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum TraceInputProvenance {
    Original {
        source: Option<rustx_types::model::projected::CanonicalMessageRef>,
        conversation_id: ConversationId,
        content_digest: String,
        locator: Option<crate::observation::content::CanonicalContentLocator>,
        message_id_source: Option<Box<crate::observation::cut::ContentBinding>>,
    },
    Derived {
        sources: Vec<rustx_types::model::projected::CanonicalMessageRef>,
        checkpoint_sources: Vec<rustx_types::model::projected::CheckpointSourceRef>,
        transformations: Vec<rustx_types::model::projected::SemanticTransformation>,
        truncated: bool,
    },
    RequestOnly,
}

/// One reconstructed provider-neutral request item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceRequestMessage {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub compaction_summary: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub input_unavailable: bool,
    /// Present only for one actual frozen request; projection detail has its own coordinate.
    pub request_occurrence: Option<rustx_types::context::checkpoint::RequestMessageOccurrence>,
    pub provenance: TraceInputProvenance,
    pub provenance_source: Option<TraceFieldSource>,
    pub role: TraceMessageRole,
    /// Canonical Ledger identity; absent for Derived and request-only input.
    pub message_id: Option<MessageId>,
    /// User provenance or the request-local Derived transformation label.
    pub source: Option<String>,
    pub blocks: Vec<TraceContentBlock>,
    pub truncated: bool,
}

/// One canonical accepted message, projected for inspection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceMessageDetail {
    pub message_id: MessageId,
    pub role: TraceMessageRole,
    pub source: Option<String>,
    pub blocks: Vec<TraceContentBlock>,
    pub truncated: bool,
}

/// The closed projected content vocabulary.
///
/// Each variant is a semantic the browser can render with the matching
/// presentation primitive: prose as Markdown, structure as a JSON reader,
/// source as code, artifacts through the existing durable carrier.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum TraceContentBlock {
    RuntimeArchive {
        text: TraceText,
    },
    Text {
        text: TraceText,
    },
    Reasoning {
        text: TraceText,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        text_absent: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        has_provider_state: bool,
    },
    Refusal {
        text: TraceText,
    },
    Json {
        value: TraceJson,
    },
    ToolCall {
        call_id: ToolCallId,
        tool_id: ToolId,
        name: String,
        arguments: TraceJson,
    },
    /// A Tool result item inside a reconstructed request context.
    ToolResult {
        call_id: ToolCallId,
        tool_id: ToolId,
        outcome: TraceToolOutcome,
        blocks: Vec<TraceContentBlock>,
        truncated: bool,
    },
    Image {
        artifact: TraceArtifact,
        alt: Option<String>,
        /// A bound image is identified by the containing request and artifact ID.
        #[serde(skip_serializing_if = "Option::is_none")]
        frozen_bytes: Option<u32>,
    },
    File {
        artifact: TraceArtifact,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    /// A Session-owned workspace upload reference.
    Upload {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        batch_id: Option<String>,
    },
}

/// The historical model-facing Tool definition of one request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceToolDefinition {
    pub tool_id: ToolId,
    pub name: String,
    pub description: TraceText,
    pub input_schema: TraceJson,
}

/// How far one Tool call progressed, by its own native evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TraceToolLifecycle {
    /// The model assembled the call. Execution is not implied.
    Proposed,
    /// A durable start fact exists for this exact call and Tool.
    Started,
    /// A canonical Tool message was accepted for this exact call.
    Settled,
}

/// Heavy Tool inspection detail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceToolDetail {
    pub call_id: ToolCallId,
    pub tool_id: ToolId,
    pub name: Option<String>,
    pub lifecycle: TraceToolLifecycle,
    /// Exact structured arguments from the canonical `ToolCall` proposal.
    pub arguments: Option<TraceJson>,
    /// Program source identified by a native Tool contract, when there is one.
    pub source: Option<TraceToolSource>,
    /// The historical definition this call's own request carried.
    pub definition: Option<TraceToolDefinition>,
    pub result: Option<TraceToolResult>,
}

/// Program source carried by an argument field of a native Tool contract.
///
/// This exists only where a rustX native Tool identity states unambiguously
/// that one named argument is a program. It is never inferred from a value's
/// shape, a filename, or a file extension.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceToolSource {
    /// The argument field the native contract identifies as program source.
    pub field: String,
    pub text: TraceText,
    /// Highlighting language, present only when the native contract fixes
    /// it. A tool whose contract does not fix a language leaves this absent
    /// rather than guessing from the source.
    pub language: Option<String>,
}

/// The canonical execution result of one Tool call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceToolResult {
    pub outcome: TraceToolOutcome,
    /// Typed status detail: the error, denial reason, or cancellation reason.
    pub detail: Option<TraceText>,
    pub blocks: Vec<TraceContentBlock>,
    pub blocks_truncated: bool,
    pub duration_ms: u64,
    pub exit_code: Option<i32>,
    pub attachments: Vec<TraceArtifact>,
    /// Tool-owned output truncation recorded by the execution itself.
    pub truncation: Option<TraceToolTruncation>,
    /// Runtime-owned managed-output continuation metadata, when present.
    pub managed_output: Option<TraceManagedOutput>,
}

/// Tool-recorded output truncation, distinct from Trace's own bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceToolTruncation {
    pub truncated: bool,
    pub original_bytes: Option<u64>,
}

/// Managed textual-output continuation metadata.
///
/// The recorded locator is an inspectable execution fact. It is presentation
/// data only and confers no filesystem, execution, or recovery authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceManagedOutput {
    /// Whether capture retained complete output at settlement. Later temporary
    /// cleanup does not change this fact or reconstruct full output from preview.
    pub complete: bool,
    /// Whether capture allocated an output file; current OS retention is not probed.
    pub available: bool,
    /// Exact native locator, when output storage owns one.
    pub locator: Option<std::path::PathBuf>,
    /// The bounded advisory output-storage diagnostic, when one was recorded.
    pub diagnostic: Option<TraceText>,
}

//! SQLite-free domain contracts and backend boundary for conversation recall.
//!
//! Callers in `tools`, `context`, and `agent` depend only on this module; the
//! concrete SQLite-backed adapter binds `SessionId` internally inside
//! `crate::local_runtime::search`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustx_durable::CanonicalStore;
use rustx_durable::history::ConversationHistoryScope;
use rustx_types::capabilities::selection::SourceExposure;
use rustx_types::message::types::ContentBlockIndex;
use rustx_types::runtime::identity::{ConversationId, MessageId, ToolCallId, ToolId};
use serde::{Deserialize, Serialize};

use crate::runtime::CancellationSignal;

/// Default maximum distinct messages allowed per term before Strategy B drops it as too frequent.
pub const DEFAULT_PRECHECK_RARE_MAX_MESSAGES: usize = 5;

/// Canonical role of an indexed conversation message.
#[derive(
    schemars::JsonSchema,
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SearchMessageRole {
    User,
    Assistant,
    Tool,
}

impl SearchMessageRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "user" => Some(Self::User),
            "assistant" => Some(Self::Assistant),
            "tool" => Some(Self::Tool),
            _ => None,
        }
    }
}

/// Kind of allowlisted searchable text extracted from a canonical message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentPartKind {
    Text,
    UploadName,
    ToolCall,
    ToolResult,
}

impl DocumentPartKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::UploadName => "upload_name",
            Self::ToolCall => "tool_call",
            Self::ToolResult => "tool_result",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "text" => Some(Self::Text),
            "upload_name" => Some(Self::UploadName),
            "tool_call" => Some(Self::ToolCall),
            "tool_result" => Some(Self::ToolResult),
            _ => None,
        }
    }
}

/// Exact canonical position of a tool call or result within its owning assistant message.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ToolOccurrenceAnchor {
    pub assistant_message_id: MessageId,
    pub block_index: ContentBlockIndex,
}

/// Controls whether a zero-hit strict `AND` query falls back to relaxed `OR`,
/// or runs relaxed pure-BM25 directly for pagination consistency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryPolicy {
    Strict,
    Relaxed,
    RelaxedOnly,
}

/// Controls hit ranking for strict matches; relaxed queries always use pure BM25.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RankingMode {
    StrictBm25,
    RecencyWeightedBm25 { now_ms: i64, half_life_days: f64 },
}

/// Selects retired vs active canonical messages within a compacted conversation cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetirementFilter {
    RetiredOnly,
    AllVisible,
    ActiveOnly,
}

/// Monotonic revision identity of one index generation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct IndexRevision {
    pub index_epoch: String,
    pub revision: u64,
}

/// UTF-8 byte span into [`SearchExcerpt::text`], sorted and non-overlapping on char boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct HighlightSpan {
    pub start: usize,
    pub end: usize,
}

/// Plain-text excerpt with non-HTML highlight spans.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchExcerpt {
    pub text: String,
    pub highlights: Vec<HighlightSpan>,
}

/// Coverage of a captured conversation lineage within the current search index epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineageCoverage {
    pub covered: bool,
    pub any_indexed: bool,
}

/// Bounds a synchronous lineage catch-up pass before continuing later or falling back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchCatchUpBudget {
    pub max_entries: usize,
    pub max_bytes: usize,
    pub max_duration: Duration,
}

impl Default for SearchCatchUpBudget {
    fn default() -> Self {
        Self {
            max_entries: 256,
            max_bytes: 2 * 1024 * 1024,
            max_duration: Duration::from_millis(250),
        }
    }
}

/// Terminal disposition of one bounded catch-up pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchCatchUpStatus {
    Complete,
    BudgetExhausted,
    TimedOut,
    Cancelled,
    SessionDeleted,
}

/// Outcome of one bounded catch-up pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchCatchUpReport {
    pub status: SearchCatchUpStatus,
    pub rewound: bool,
    pub entries_scanned: usize,
    pub documents_inserted: usize,
    pub revision: Option<IndexRevision>,
}

impl SearchCatchUpReport {
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.status == SearchCatchUpStatus::Complete
    }
}

/// Session-bound conversation search request; callers cannot choose a `SessionId`.
#[derive(Debug, Clone, PartialEq)]
pub struct ScopedConversationSearchRequest {
    pub query: String,
    pub policy: QueryPolicy,
    pub ranking: RankingMode,
    pub history: ConversationHistoryScope,
    pub before_ordinal: Option<u64>,
    pub retirement_filter: RetirementFilter,
    pub roles: Option<Vec<SearchMessageRole>>,
    pub include_tools: bool,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub exclude_message_ids: Vec<MessageId>,
    pub offset: usize,
    pub limit: usize,
    pub include_month_buckets: bool,
    pub expected_revision: Option<IndexRevision>,
}

/// One deduplicated hit within the backend's bound session.
#[derive(Debug, Clone, PartialEq)]
pub struct ScopedConversationSearchHit {
    pub source_conversation_id: ConversationId,
    pub entry_id: u64,
    pub message_ordinal: u64,
    pub message_id: MessageId,
    pub anchor_message_id: MessageId,
    pub committed_at_ms: i64,
    pub role: SearchMessageRole,
    pub part_kind: DocumentPartKind,
    pub part_index: u32,
    pub tool_name: Option<String>,
    pub tool_id: Option<ToolId>,
    pub tool_call_id: Option<ToolCallId>,
    pub tool_occurrence: Option<ToolOccurrenceAnchor>,
    pub score: f64,
    pub excerpt: SearchExcerpt,
}

/// One paginated search response captured at a single index revision snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct ScopedConversationSearchPage {
    pub revision: IndexRevision,
    pub total_unique_messages: u64,
    pub by_month: BTreeMap<String, u64>,
    pub relaxed_applied: bool,
    pub hits: Vec<ScopedConversationSearchHit>,
    pub has_more: bool,
}

/// Session-bound read-only rare-term precheck request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrecheckTermsRequest {
    pub history: ConversationHistoryScope,
    pub before_ordinal: Option<u64>,
    pub retirement_filter: RetirementFilter,
    pub roles: Option<Vec<SearchMessageRole>>,
    pub include_tools: bool,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub exclude_message_ids: Vec<MessageId>,
    pub terms: Vec<String>,
    pub rare_max_messages: usize,
    pub deadline: Option<Instant>,
}

/// Best matching part metadata for one candidate message returned by precheck.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrecheckCandidateRow {
    pub committed_at_ms: i64,
    pub message_id: MessageId,
    pub source_conversation_id: ConversationId,
    pub message_ordinal: u64,
    pub role: SearchMessageRole,
    pub tool_name: Option<String>,
    pub excerpt_text: String,
}

/// Rare-term precheck outcome for one query term.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrecheckTermMatch {
    TooFrequent,
    Matches {
        message_count: usize,
        candidates: Vec<PrecheckCandidateRow>,
    },
}

/// Aggregated read-only precheck result captured at one index revision snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrecheckTermLookup {
    pub revision: IndexRevision,
    pub any_indexed: bool,
    pub terms: BTreeMap<String, PrecheckTermMatch>,
}

/// Typed backend errors exposed without leaking SQLite details.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConversationSearchBackendError {
    #[error("invalid search query: {0}")]
    InvalidQuery(String),
    #[error("search query exceeds limits ({bytes} bytes, {terms} terms)")]
    QueryTooLarge { bytes: usize, terms: usize },
    #[error(
        "search index revision changed (expected {}:{} got {}:{})",
        expected.index_epoch,
        expected.revision,
        actual.index_epoch,
        actual.revision
    )]
    StaleRevision {
        expected: IndexRevision,
        actual: IndexRevision,
    },
    #[error("search operation cancelled")]
    Cancelled,
    #[error("search index corrupt: {0}")]
    Corrupt(String),
    #[error("incompatible search index format: {0}")]
    IncompatibleFormat(String),
    #[error("transient search storage failure: {0}")]
    TransientStorage(String),
    #[error("search index unavailable: {0}")]
    Unavailable(String),
}

/// Session-bound conversation recall backend implemented outside `src/tools/`,
/// `src/context/`, and `src/agent/`.
pub trait ConversationSearchBackend: Send + Sync {
    /// Checks whether every non-empty segment in `scope` is indexed in the current epoch.
    ///
    /// # Errors
    ///
    /// Returns [`ConversationSearchBackendError`] when the index exists and cannot be read.
    fn is_lineage_covered(
        &self,
        scope: &ConversationHistoryScope,
    ) -> Result<LineageCoverage, ConversationSearchBackendError>;

    /// Runs bounded catch-up across all segments in `scope`.
    ///
    /// # Errors
    ///
    /// Returns [`ConversationSearchBackendError`] when the index or source store fails.
    fn catch_up_lineage(
        &self,
        scope: &ConversationHistoryScope,
        budget: SearchCatchUpBudget,
        cancel: &CancellationSignal,
    ) -> Result<SearchCatchUpReport, ConversationSearchBackendError>;

    /// Executes a scoped read-only search query inside the bound session.
    ///
    /// # Errors
    ///
    /// Returns [`ConversationSearchBackendError`] on invalid query, stale revision,
    /// cancellation, corruption, or storage failure.
    fn search(
        &self,
        request: ScopedConversationSearchRequest,
        cancel: &CancellationSignal,
    ) -> Result<ScopedConversationSearchPage, ConversationSearchBackendError>;

    /// Executes a strictly read-only rare-term precheck inside the bound session.
    ///
    /// # Errors
    ///
    /// Returns [`ConversationSearchBackendError`] on oversized terms, cancellation,
    /// deadline expiration, corruption, or storage failure.
    fn precheck_terms(
        &self,
        request: PrecheckTermsRequest,
        cancel: &CancellationSignal,
    ) -> Result<PrecheckTermLookup, ConversationSearchBackendError>;
}

/// Current-turn identities excluded from historical recall and anchor resolution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnHistoryExclusion {
    pub excluded_message_ids: BTreeSet<MessageId>,
    pub current_turn_anchor_ids: Vec<MessageId>,
}

/// Per-turn recall capabilities and exclusions supplied to recall tools and precheck.
#[derive(Clone)]
pub struct ConversationRecallExecutionContext {
    pub conversation_id: ConversationId,
    pub store: Arc<dyn CanonicalStore>,
    pub search_backend: Option<Arc<dyn ConversationSearchBackend>>,
    pub turn_exclusion: TurnHistoryExclusion,
    pub read_guidance_route: SourceExposure,
    pub search_guidance_route: SourceExposure,
}

impl std::fmt::Debug for ConversationRecallExecutionContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationRecallExecutionContext")
            .field("conversation_id", &self.conversation_id)
            .field("has_search_backend", &self.search_backend.is_some())
            .field("turn_exclusion", &self.turn_exclusion)
            .field("read_guidance_route", &self.read_guidance_route)
            .field("search_guidance_route", &self.search_guidance_route)
            .finish_non_exhaustive()
    }
}

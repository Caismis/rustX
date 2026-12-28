//! Backend-independent domain contracts for conversation search indexing and queries.

use std::collections::BTreeMap;
use std::time::Duration;

use rustx_durable::history::ConversationHistoryScope;
use rustx_types::message::types::ContentBlockIndex;
use rustx_types::runtime::identity::{
    ConversationId, MessageId, SessionId, SessionNodeId, ToolCallId, ToolId,
};
use serde::{Deserialize, Serialize};

/// Canonical role of an indexed conversation message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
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

/// One allowlisted searchable document extracted from a canonical message record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedSearchDocument {
    pub session_id: SessionId,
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
    pub plain_text: String,
}

/// Controls whether a zero-hit strict `AND` query falls back to relaxed `OR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryPolicy {
    Strict,
    Relaxed,
}

/// Controls hit ranking for strict matches; relaxed fallback always uses pure BM25.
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

/// Search predicate scoped to one conversation's lineage cut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationSearchScope {
    pub session_id: SessionId,
    pub history: ConversationHistoryScope,
    pub before_ordinal: Option<u64>,
    pub retirement_filter: RetirementFilter,
    pub roles: Option<Vec<SearchMessageRole>>,
    pub include_tools: bool,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub exclude_message_ids: Vec<MessageId>,
}

/// Search predicate scoped to an explicit allowlist of authorized sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrossSessionSearchScope {
    pub authorized_sessions: Vec<SessionId>,
    pub include_tools: bool,
    pub roles: Option<Vec<SearchMessageRole>>,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
}

/// Authorization and visibility boundary applied before deduplication and pagination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchScope {
    Conversation(Box<ConversationSearchScope>),
    Sessions(CrossSessionSearchScope),
}

/// Monotonic revision identity of one index generation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct IndexRevision {
    pub index_epoch: String,
    pub revision: u64,
}

/// Read-only search query request.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchQueryRequest {
    pub query: String,
    pub policy: QueryPolicy,
    pub ranking: RankingMode,
    pub scope: SearchScope,
    pub offset: usize,
    pub limit: usize,
    pub include_month_buckets: bool,
    pub expected_revision: Option<IndexRevision>,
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

/// One deduplicated message hit representing the best-scoring matching document part.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub session_id: SessionId,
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
pub struct SearchPage {
    pub revision: IndexRevision,
    pub total_unique_messages: u64,
    pub by_month: BTreeMap<String, u64>,
    pub relaxed_applied: bool,
    pub hits: Vec<SearchHit>,
    pub has_more: bool,
}

/// Distinct matching message counts for individual terms within a conversation scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermFrequencyReport {
    pub revision: IndexRevision,
    pub counts: BTreeMap<String, u64>,
}

/// Physical ingestion cursor state for one `(session_id, conversation_id)` stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorState {
    pub index_epoch: String,
    pub examined_through: u64,
    pub generation: u64,
}

/// One contiguous physical ingestion batch to apply atomically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexBatch {
    pub session_id: SessionId,
    pub conversation_id: ConversationId,
    pub index_epoch: String,
    pub expected_generation: u64,
    pub after_entry_id: u64,
    pub examined_through: u64,
    pub documents: Vec<ExtractedSearchDocument>,
    /// Tool occurrences whose previously indexed `ToolCall` documents must be removed
    /// atomically because their later `Tool` result revealed recall mediation.
    pub excluded_tool_occurrences: Vec<ToolOccurrenceAnchor>,
}

/// Outcome of an atomic [`IndexBatch`] application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchApplyOutcome {
    Applied {
        examined_through: u64,
        inserted_documents: usize,
        revision: IndexRevision,
    },
    AlreadyCovered {
        current_through: u64,
    },
    GapRejected {
        current_through: u64,
    },
    StaleEpoch,
    StaleGeneration {
        current_generation: u64,
    },
    SessionDeleted,
}

/// Outcome of an atomic physical conversation rewind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RewindOutcome {
    Rewound {
        examined_through: u64,
        generation: u64,
        removed_documents: usize,
        revision: IndexRevision,
    },
    StaleEpoch,
    StaleGeneration {
        current_generation: u64,
    },
    NotAhead {
        current_through: u64,
    },
    SessionDeleted,
}

/// One physical conversation lineage edge mirrored inside the search index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineageEdge {
    pub conversation_id: ConversationId,
    pub parent_conversation_id: Option<ConversationId>,
    pub parent_through_entry: Option<u64>,
    pub retired: bool,
}

/// Relationship of a source entry to the caller's active conversation node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineageVisibility {
    ActiveLocal {
        node_id: SessionNodeId,
        conversation_id: ConversationId,
    },
    ActiveInherited {
        active_node_id: SessionNodeId,
        active_conversation_id: ConversationId,
        source_conversation_id: ConversationId,
        cutoff_entry: u64,
    },
    InactiveBranch {
        source_node_id: Option<SessionNodeId>,
        source_conversation_id: ConversationId,
    },
}

/// Typed failures exposed by the search subsystem without leaking storage internals.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SearchError {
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
    #[error("invalid index batch: {0}")]
    InvalidBatch(String),
    #[error("search index corrupt: {0}")]
    IndexCorrupt(String),
    #[error("incompatible search index format: {0}")]
    IncompatibleFormat(String),
    #[error("transient search storage failure: {0}")]
    TransientStorage(String),
    #[error("search index unavailable: {0}")]
    Unavailable(String),
}

/// Bounds a synchronous catch-up pass before continuing later or falling back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatchUpBudget {
    pub max_entries: usize,
    pub max_bytes: usize,
    pub max_duration: Duration,
}

impl Default for CatchUpBudget {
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
pub enum CatchUpStatus {
    Complete,
    BudgetExhausted,
    TimedOut,
    Cancelled,
    SessionDeleted,
}

/// Outcome of one bounded catch-up pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatchUpOutcome {
    pub status: CatchUpStatus,
    pub rewound: bool,
    pub entries_scanned: usize,
    pub documents_inserted: usize,
    pub revision: Option<IndexRevision>,
}

impl CatchUpOutcome {
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.status == CatchUpStatus::Complete
    }
}

/// Batch sizing for low-priority historical backfill passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackfillBatchConfig {
    pub max_entries: usize,
    pub max_bytes: usize,
}

impl Default for BackfillBatchConfig {
    fn default() -> Self {
        Self {
            max_entries: 128,
            max_bytes: 1024 * 1024,
        }
    }
}

/// Outcome of one cancellable backfill pass over dirty and live sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackfillPassReport {
    pub sessions_visited: usize,
    pub conversations_scanned: usize,
    pub entries_scanned: usize,
    pub documents_inserted: usize,
    pub rewinds_repaired: usize,
    pub cancelled: bool,
    pub complete: bool,
    pub revision: Option<IndexRevision>,
}

/// Lineage resolution for a source hit derived from catalog metadata and mirrored index edges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSourceHit {
    pub session_id: SessionId,
    pub source_conversation_id: ConversationId,
    pub source_entry_id: u64,
    pub visibility: LineageVisibility,
}

//! Shared, fork-aware, rebuildable conversation search index.
//!
//! All SQLite handles and query internals stay private inside the `store`
//! module. Public callers interact strictly through rustX domain types.

mod backend;
pub mod extract;
pub mod query;
mod store;
pub mod sync;
pub mod text;
pub mod types;

pub use backend::SessionSearchBackend;
pub use extract::{
    excluded_recall_tool_occurrence, extract_documents, is_recall_tool, redact_secrets,
};
pub use query::{
    CompiledQuery, MAX_QUERY_BYTES, MAX_QUERY_TERMS, compile_query, compile_single_term,
};
pub use store::{APPLICATION_ID, FORMAT_ID, SearchIndexStore, TOKENIZER_ID, USER_VERSION};
pub use sync::{
    BackgroundSearchWorkerHandle, ConversationSearchIndex, arm_search_indexing,
    purge_session_if_present,
};
pub use text::{
    DEFAULT_EXCERPT_MAX_CHARS, GAP_TOKEN, TOKEN_BREAK, build_plain_excerpt, is_cjk_char,
    is_combining_mark, sanitize_input_text, split_cjk,
};
pub use types::{
    BackfillBatchConfig, BackfillPassReport, BatchApplyOutcome, CatchUpBudget, CatchUpOutcome,
    CatchUpStatus, ConversationSearchScope, CrossSessionSearchScope, CursorState,
    DEFAULT_PRECHECK_RARE_MAX_MESSAGES, DocumentPartKind, ExtractedSearchDocument, HighlightSpan,
    IndexBatch, IndexRevision, LineageCoverage, LineageEdge, LineageVisibility,
    PrecheckCandidateRow, PrecheckTermLookup, PrecheckTermMatch, QueryPolicy, RankingMode,
    ResolvedSourceHit, RetirementFilter, RewindOutcome, SearchError, SearchExcerpt, SearchHit,
    SearchMessageRole, SearchPage, SearchQueryRequest, SearchScope, TermFrequencyReport,
    ToolOccurrenceAnchor,
};

#[cfg(test)]
pub(crate) mod sync_tests;
#[cfg(test)]
mod tests;

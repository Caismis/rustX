use std::sync::Arc;

use rustx_identity::SessionId;
use rustx_session::history::ConversationHistoryScope;

use crate::runtime::recall::{
    ConversationSearchBackend, ConversationSearchBackendError, PrecheckTermLookup,
    PrecheckTermsRequest, ScopedConversationSearchHit, ScopedConversationSearchPage,
    ScopedConversationSearchRequest, SearchCatchUpBudget, SearchCatchUpReport, SearchCatchUpStatus,
};
use rustx_transcript::runtime::cancellation::CancellationSignal;

use super::sync::ConversationSearchIndex;
use super::types::{
    CatchUpBudget, CatchUpStatus, ConversationSearchScope, SearchError, SearchHit,
    SearchQueryRequest, SearchScope,
};

/// Session-bound search backend that fixes `session_id` internally so callers
/// in `tools`, `context`, and `agent` can never query across sessions.
#[derive(Clone)]
pub struct SessionSearchBackend {
    index: Arc<ConversationSearchIndex>,
    session_id: SessionId,
}

impl SessionSearchBackend {
    #[must_use]
    pub fn new(index: Arc<ConversationSearchIndex>, session_id: SessionId) -> Self {
        Self { index, session_id }
    }
}

impl ConversationSearchBackend for SessionSearchBackend {
    fn catch_up_lineage(
        &self,
        scope: &ConversationHistoryScope,
        budget: SearchCatchUpBudget,
        cancel: &CancellationSignal,
    ) -> Result<SearchCatchUpReport, ConversationSearchBackendError> {
        let outcome = self
            .index
            .catch_up_lineage_with_cancel(
                &self.session_id,
                scope,
                CatchUpBudget {
                    max_entries: budget.max_entries,
                    max_bytes: budget.max_bytes,
                    max_duration: budget.max_duration,
                },
                &cancel.physical().child_token(),
            )
            .map_err(map_search_error)?;
        Ok(SearchCatchUpReport {
            status: map_catch_up_status(outcome.status),
            rewound: outcome.rewound,
            entries_scanned: outcome.entries_scanned,
            documents_inserted: outcome.documents_inserted,
            revision: outcome.revision,
        })
    }

    fn search(
        &self,
        request: ScopedConversationSearchRequest,
        cancel: &CancellationSignal,
    ) -> Result<ScopedConversationSearchPage, ConversationSearchBackendError> {
        let scope = ConversationSearchScope {
            session_id: self.session_id.clone(),
            history: request.history,
            before_ordinal: request.before_ordinal,
            retirement_filter: request.retirement_filter,
            roles: request.roles,
            include_tools: request.include_tools,
            since_ms: request.since_ms,
            until_ms: request.until_ms,
            exclude_message_ids: request.exclude_message_ids,
        };
        let page = self
            .index
            .search_with_cancel(
                SearchQueryRequest {
                    query: request.query,
                    policy: request.policy,
                    ranking: request.ranking,
                    scope: SearchScope::Conversation(Box::new(scope)),
                    offset: request.offset,
                    limit: request.limit,
                    include_month_buckets: request.include_month_buckets,
                    expected_revision: request.expected_revision,
                },
                &cancel.physical().child_token(),
            )
            .map_err(map_search_error)?;
        Ok(ScopedConversationSearchPage {
            incomplete: page.incomplete,
            revision: page.revision,
            total_unique_messages: page.total_unique_messages,
            by_month: page.by_month,
            relaxed_applied: page.relaxed_applied,
            hits: page.hits.into_iter().map(strip_session_id).collect(),
            has_more: page.has_more,
        })
    }

    fn precheck_terms(
        &self,
        request: PrecheckTermsRequest,
        cancel: &CancellationSignal,
    ) -> Result<PrecheckTermLookup, ConversationSearchBackendError> {
        let scope = ConversationSearchScope {
            session_id: self.session_id.clone(),
            history: request.history,
            before_ordinal: request.before_ordinal,
            retirement_filter: request.retirement_filter,
            roles: request.roles,
            include_tools: request.include_tools,
            since_ms: request.since_ms,
            until_ms: request.until_ms,
            exclude_message_ids: request.exclude_message_ids,
        };
        self.index
            .precheck_terms(
                &scope,
                &request.terms,
                request.rare_max_messages,
                &cancel.physical().child_token(),
                request.deadline,
            )
            .map_err(map_search_error)
    }
}

fn strip_session_id(hit: SearchHit) -> ScopedConversationSearchHit {
    ScopedConversationSearchHit {
        source_conversation_id: hit.source_conversation_id,
        entry_id: hit.entry_id,
        message_ordinal: hit.message_ordinal,
        message_id: hit.message_id,
        anchor_message_id: hit.anchor_message_id,
        committed_at_ms: hit.committed_at_ms,
        role: hit.role,
        part_kind: hit.part_kind,
        part_index: hit.part_index,
        tool_name: hit.tool_name,
        tool_id: hit.tool_id,
        tool_call_id: hit.tool_call_id,
        tool_occurrence: hit.tool_occurrence,
        score: hit.score,
        excerpt: hit.excerpt,
    }
}

const fn map_catch_up_status(status: CatchUpStatus) -> SearchCatchUpStatus {
    match status {
        CatchUpStatus::Complete => SearchCatchUpStatus::Complete,
        CatchUpStatus::BudgetExhausted => SearchCatchUpStatus::BudgetExhausted,
        CatchUpStatus::TimedOut => SearchCatchUpStatus::TimedOut,
        CatchUpStatus::Cancelled => SearchCatchUpStatus::Cancelled,
        CatchUpStatus::SessionDeleted => SearchCatchUpStatus::SessionDeleted,
    }
}

fn map_search_error(error: SearchError) -> ConversationSearchBackendError {
    match error {
        SearchError::InvalidQuery(message) => ConversationSearchBackendError::InvalidQuery(message),
        SearchError::QueryTooLarge { bytes, terms } => {
            ConversationSearchBackendError::QueryTooLarge { bytes, terms }
        }
        SearchError::StaleRevision { expected, actual } => {
            ConversationSearchBackendError::StaleRevision { expected, actual }
        }
        SearchError::Cancelled => ConversationSearchBackendError::Cancelled,
        SearchError::IndexCorrupt(message) => ConversationSearchBackendError::Corrupt(message),
        SearchError::IncompatibleFormat(message) => {
            ConversationSearchBackendError::IncompatibleFormat(message)
        }
        SearchError::TransientStorage(message) => {
            ConversationSearchBackendError::TransientStorage(message)
        }
        SearchError::InvalidBatch(message) | SearchError::Unavailable(message) => {
            ConversationSearchBackendError::Unavailable(message)
        }
    }
}

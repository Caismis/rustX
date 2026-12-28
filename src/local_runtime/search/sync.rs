//! Lifecycle coordination, batch writer, bounded catch-up, and deletion fencing
//! for the shared conversation search index.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError, RwLock, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustx_durable::history::{ConversationHistoryScope, PhysicalConversationLineage};
use rustx_durable::{ConversationStoreError, SqliteConversationStore};
use rustx_types::runtime::identity::{ConversationId, SessionId};
use tokio_util::sync::CancellationToken;

use crate::local_runtime::session::CatalogLiveIndex;
use crate::runtime::conversation_runtime::ConversationRuntime;

use super::extract::{excluded_recall_tool_occurrence, extract_documents};
use super::store::{SearchIndexStore, rebuild_atomically};
use super::types::{
    BackfillBatchConfig, BackfillPassReport, BatchApplyOutcome, CatchUpBudget, CatchUpOutcome,
    ConversationSearchScope, IndexBatch, IndexRevision, LineageEdge, ResolvedSourceHit,
    RewindOutcome, SearchError, SearchPage, SearchQueryRequest, SearchScope, TermFrequencyReport,
};

const MAX_CONCURRENT_RETRY_ATTEMPTS: usize = 4;
const MAX_SEARCH_FENCE_RETRIES: usize = 2;
const BACKFILL_ERROR_RETRY_DELAY: Duration = Duration::from_millis(50);

struct WriterSlot {
    store: Option<SearchIndexStore>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(not(unix))]
    len: u64,
}

impl FileIdentity {
    fn stat(path: &Path) -> Option<Self> {
        // Read file identity via stat(2) without opening a separate descriptor.
        let metadata = fs::metadata(path).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            Some(Self {
                dev: metadata.dev(),
                ino: metadata.ino(),
            })
        }
        #[cfg(not(unix))]
        {
            Some(Self {
                len: metadata.len(),
            })
        }
    }
}

struct CachedReader {
    file_id: FileIdentity,
    store: SearchIndexStore,
}

struct SessionCancelEntry {
    epoch: u64,
    token: CancellationToken,
    waiters: usize,
}

#[derive(Default)]
struct DeleteFenceState {
    next_cancel_epoch: u64,
    fenced_sessions: HashSet<SessionId>,
    session_cancels: HashMap<SessionId, SessionCancelEntry>,
}

#[derive(Default)]
struct WakeSignal {
    seq: Mutex<u64>,
    condvar: Condvar,
}

impl WakeSignal {
    fn notify_one(&self) {
        let mut seq = self.seq.lock().unwrap_or_else(PoisonError::into_inner);
        *seq = seq.wrapping_add(1);
        self.condvar.notify_one();
    }

    fn notify_all(&self) {
        let mut seq = self.seq.lock().unwrap_or_else(PoisonError::into_inner);
        *seq = seq.wrapping_add(1);
        self.condvar.notify_all();
    }

    fn current_seq(&self) -> u64 {
        *self.seq.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_after(&self, observed_seq: u64, timeout: Option<Duration>) -> u64 {
        let seq = self.seq.lock().unwrap_or_else(PoisonError::into_inner);
        if *seq != observed_seq {
            return *seq;
        }
        let seq = match timeout {
            Some(duration) => {
                self.condvar
                    .wait_timeout_while(seq, duration, |current| *current == observed_seq)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => self
                .condvar
                .wait_while(seq, |current| *current == observed_seq)
                .unwrap_or_else(PoisonError::into_inner),
        };
        *seq
    }
}

/// Handle controlling the low-priority background search backfill worker.
pub struct BackgroundSearchWorkerHandle {
    cancel: CancellationToken,
    wake: Arc<WakeSignal>,
    thread: Option<JoinHandle<()>>,
}

impl BackgroundSearchWorkerHandle {
    /// Requests cooperative shutdown of the background worker.
    pub fn cancel(&self) {
        self.cancel.cancel();
        self.wake.notify_all();
    }

    /// Cancels and waits for the background worker thread to exit.
    pub fn join(mut self) {
        self.cancel();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for BackgroundSearchWorkerHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct SessionCancelGuard<'a> {
    fences: &'a RwLock<DeleteFenceState>,
    session_id: SessionId,
    epoch: u64,
    token: CancellationToken,
}

impl SessionCancelGuard<'_> {
    fn token(&self) -> &CancellationToken {
        &self.token
    }
}

impl Drop for SessionCancelGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.fences.write().unwrap_or_else(PoisonError::into_inner);
        let remove = if let Some(entry) = state.session_cancels.get_mut(&self.session_id) {
            if entry.epoch == self.epoch {
                entry.waiters = entry.waiters.saturating_sub(1);
                entry.waiters == 0 && !state.fenced_sessions.contains(&self.session_id)
            } else {
                false
            }
        } else {
            false
        };
        if remove {
            state.session_cancels.remove(&self.session_id);
        }
    }
}

/// Coordinates lazy creation, single-writer ingestion, bounded catch-up,
/// read-only queries, deletion fencing, and atomic rebuild for one user root's
/// shared conversation search index.
pub struct ConversationSearchIndex {
    index_path: PathBuf,
    live_catalog: Arc<RwLock<Arc<CatalogLiveIndex>>>,
    writer: Mutex<WriterSlot>,
    reader: Mutex<Option<CachedReader>>,
    fences: RwLock<DeleteFenceState>,
    dirty: Mutex<BTreeSet<(SessionId, ConversationId)>>,
    wake: Arc<WakeSignal>,
    #[cfg(test)]
    before_apply_gate: Mutex<Option<Arc<crate::runtime::conversation_runtime::Gate>>>,
}

impl std::fmt::Debug for ConversationSearchIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationSearchIndex")
            .field("index_path", &self.index_path)
            .finish_non_exhaustive()
    }
}

struct ConversationSyncParams<'a> {
    session_id: &'a SessionId,
    conversation_id: &'a ConversationId,
    db_path: &'a Path,
    lineages: &'a [PhysicalConversationLineage],
    target_frontier: Option<u64>,
    max_entries: Option<usize>,
    max_bytes: Option<usize>,
    allow_oversize_first: bool,
    batch_max_entries: usize,
    batch_max_bytes: usize,
    deadline: Option<Instant>,
    yield_between_batches: bool,
    outer_cancel: Option<&'a CancellationToken>,
    session_cancel: &'a CancellationToken,
}

enum SyncError {
    Source(SearchError),
    Index(SearchError),
}

impl SyncError {
    fn into_search_error(self) -> SearchError {
        match self {
            Self::Source(err) | Self::Index(err) => err,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum SyncStop {
    #[default]
    BudgetExhausted,
    Complete,
    TimedOut,
    Cancelled,
    SessionDeleted,
}

#[derive(Default)]
struct ConversationSyncResult {
    stop: SyncStop,
    rewound: bool,
    entries_scanned: usize,
    bytes_scanned: usize,
    documents_inserted: usize,
    revision: Option<IndexRevision>,
}

struct SyncCursor {
    index_epoch: String,
    through: u64,
    generation: u64,
    stale_retries: usize,
}

struct BackfillContext<'a> {
    cancel: &'a CancellationToken,
    batch_max_entries: usize,
    batch_max_bytes: usize,
    visited_sessions: HashSet<SessionId>,
    visited_convs: HashSet<(SessionId, ConversationId)>,
    synced_lineages: HashMap<SessionId, Vec<PhysicalConversationLineage>>,
    failed_sessions: HashSet<SessionId>,
}

struct BatchCommitResult {
    cursor_through: u64,
    expected_generation: u64,
    index_epoch: String,
    session_deleted: bool,
    applied: bool,
    inserted_documents: usize,
    revision: Option<IndexRevision>,
}

impl ConversationSearchIndex {
    /// Creates a lazy coordinator targeting `<runtime_root>/search/index.sqlite`.
    ///
    /// Performs zero filesystem I/O and never opens any Session store.
    #[must_use]
    pub(crate) fn new(
        runtime_root: &Path,
        live_catalog: Arc<RwLock<Arc<CatalogLiveIndex>>>,
    ) -> Self {
        Self {
            index_path: runtime_root.join("search").join("index.sqlite"),
            live_catalog,
            writer: Mutex::new(WriterSlot { store: None }),
            reader: Mutex::new(None),
            fences: RwLock::new(DeleteFenceState::default()),
            dirty: Mutex::new(BTreeSet::new()),
            wake: Arc::new(WakeSignal::default()),
            #[cfg(test)]
            before_apply_gate: Mutex::new(None),
        }
    }

    /// Returns the filesystem path of the shared search index database.
    #[must_use]
    pub fn index_path(&self) -> &Path {
        &self.index_path
    }

    /// Records a committed canonical update asynchronously without performing SQLite I/O.
    pub fn notify_committed(&self, session_id: SessionId, conversation_id: ConversationId) {
        if self.is_session_fenced(&session_id) {
            return;
        }
        {
            let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
            dirty.insert((session_id, conversation_id));
        }
        self.wake.notify_one();
    }

    /// Immediately excludes `session_id` from queries and cancels any in-flight sync for it.
    pub fn fence_deleting_session(&self, session_id: &SessionId) {
        {
            let mut state = self.fences.write().unwrap_or_else(PoisonError::into_inner);
            state.fenced_sessions.insert(session_id.clone());
            if let Some(entry) = state.session_cancels.get(session_id) {
                entry.token.cancel();
            } else {
                let epoch = state.next_cancel_epoch;
                state.next_cancel_epoch = state.next_cancel_epoch.wrapping_add(1);
                let token = CancellationToken::new();
                token.cancel();
                state.session_cancels.insert(
                    session_id.clone(),
                    SessionCancelEntry {
                        epoch,
                        token,
                        waiters: 0,
                    },
                );
            }
        }
        let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        dirty.retain(|(sid, _)| sid != session_id);
    }

    /// Clears a deletion fence when a deletion attempt did not commit.
    pub fn unfence_session(&self, session_id: &SessionId) {
        let mut state = self.fences.write().unwrap_or_else(PoisonError::into_inner);
        state.fenced_sessions.remove(session_id);
        state.session_cancels.remove(session_id);
    }

    /// Returns true while `session_id` is fenced for deletion.
    #[must_use]
    pub fn is_session_fenced(&self, session_id: &SessionId) -> bool {
        self.fences
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .fenced_sessions
            .contains(session_id)
    }

    /// Executes a strictly read-only search query without acquiring the writer lock,
    /// triggering backfill, or opening any Session store.
    ///
    /// # Errors
    ///
    /// Propagates query validation, revision mismatch, corruption, or storage failures.
    pub fn search(&self, req: SearchQueryRequest) -> Result<SearchPage, SearchError> {
        if req.expected_revision.is_none() {
            match &req.scope {
                SearchScope::Conversation(conv) if !self.is_session_live(&conv.session_id) => {
                    return Ok(empty_page(uninitialized_revision()));
                }
                SearchScope::Sessions(scope)
                    if !scope
                        .authorized_sessions
                        .iter()
                        .any(|id| self.is_session_live(id)) =>
                {
                    return Ok(empty_page(uninitialized_revision()));
                }
                _ => {}
            }
        }
        if !self.index_path.exists() {
            if req.expected_revision.is_some() {
                return Err(SearchError::Unavailable(
                    "search index has not been initialized".to_owned(),
                ));
            }
            return Ok(empty_page(uninitialized_revision()));
        }

        self.with_readonly_store(|store| match req.scope {
            SearchScope::Conversation(ref conv) => {
                if !self.is_session_live(&conv.session_id) {
                    if let Some(expected) = req.expected_revision {
                        let rev = store.current_revision()?;
                        if expected != rev {
                            return Err(SearchError::StaleRevision {
                                expected,
                                actual: rev,
                            });
                        }
                        return Ok(empty_page(rev));
                    }
                    return Ok(empty_page(uninitialized_revision()));
                }
                let page = store.search(&req)?;
                if !self.is_session_live(&conv.session_id) {
                    return Ok(empty_page(page.revision));
                }
                Ok(page)
            }
            SearchScope::Sessions(_) => {
                let mut current_req = req;
                for attempt in 0..=MAX_SEARCH_FENCE_RETRIES {
                    let live_sessions: Vec<SessionId> = match &current_req.scope {
                        SearchScope::Sessions(s) => s
                            .authorized_sessions
                            .iter()
                            .filter(|id| self.is_session_live(id))
                            .cloned()
                            .collect(),
                        SearchScope::Conversation(_) => unreachable!("matched Sessions"),
                    };
                    if live_sessions.is_empty() {
                        if let Some(expected) = &current_req.expected_revision {
                            let actual = store.current_revision()?;
                            if expected != &actual {
                                return Err(SearchError::StaleRevision {
                                    expected: expected.clone(),
                                    actual,
                                });
                            }
                            return Ok(empty_page(actual));
                        }
                        return Ok(empty_page(uninitialized_revision()));
                    }
                    if let SearchScope::Sessions(ref mut s) = current_req.scope {
                        s.authorized_sessions = live_sessions;
                    }
                    let mut page = store.search(&current_req)?;
                    let raced_session = match &current_req.scope {
                        SearchScope::Sessions(s) => s
                            .authorized_sessions
                            .iter()
                            .any(|id| !self.is_session_live(id)),
                        SearchScope::Conversation(_) => unreachable!("matched Sessions"),
                    };
                    let before_len = page.hits.len();
                    page.hits
                        .retain(|hit| self.is_session_live(&hit.session_id));
                    if !raced_session && page.hits.len() == before_len {
                        return Ok(page);
                    }
                    if attempt == MAX_SEARCH_FENCE_RETRIES {
                        page.total_unique_messages = page.hits.len() as u64;
                        page.has_more = false;
                        return Ok(page);
                    }
                }
                Ok(empty_page(uninitialized_revision()))
            }
        })
    }

    /// Counts distinct matching messages per single term strictly read-only.
    ///
    /// Never creates `index.sqlite`, acquires the writer lock, or starts backfill.
    ///
    /// # Errors
    ///
    /// Propagates query limit, corruption, or storage errors.
    pub fn count_term_message_frequencies(
        &self,
        scope: &ConversationSearchScope,
        terms: &[String],
    ) -> Result<TermFrequencyReport, SearchError> {
        if !self.index_path.exists() || !self.is_session_live(&scope.session_id) {
            return Ok(zero_term_report(uninitialized_revision(), terms));
        }
        let report =
            self.with_readonly_store(|store| store.count_term_message_frequencies(scope, terms))?;
        if !self.is_session_live(&scope.session_id) {
            return Ok(zero_term_report(report.revision, terms));
        }
        Ok(report)
    }

    /// Resolves source hit lineage visibility using catalog metadata and the mirrored
    /// `conversation_lineage` table only. Opens zero Session stores.
    ///
    /// # Errors
    ///
    /// Propagates read-only index errors if `index.sqlite` exists and cannot be read.
    pub fn resolve_source_hit(
        &self,
        session_id: &SessionId,
        source_conversation_id: &ConversationId,
        source_entry_id: u64,
    ) -> Result<Option<ResolvedSourceHit>, SearchError> {
        if !self.is_session_live(session_id) || !self.index_path.exists() {
            return Ok(None);
        }
        let catalog = self.live_catalog_snapshot();
        let Some((active_node, active_conv, conv_to_node)) =
            catalog.session_active_lineage_info(session_id)
        else {
            return Ok(None);
        };
        let visibility = self.with_readonly_store(|store| {
            store.resolve_source_lineage(
                session_id,
                &active_node,
                &active_conv,
                source_conversation_id,
                source_entry_id,
                |cid| conv_to_node.get(cid).cloned(),
            )
        })?;
        if !self.is_session_live(session_id) {
            return Ok(None);
        }
        Ok(Some(ResolvedSourceHit {
            session_id: session_id.clone(),
            source_conversation_id: source_conversation_id.clone(),
            source_entry_id,
            visibility,
        }))
    }

    /// Bounded synchronous catch-up for one conversation stream.
    ///
    /// Reads the Session store read-only without activating a runtime or holding
    /// the catalog mutex across SQLite I/O.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError`] if the search index or Session store cannot be read/written.
    pub fn catch_up_conversation(
        &self,
        session_id: &SessionId,
        conversation_id: &ConversationId,
        budget: CatchUpBudget,
    ) -> Result<CatchUpOutcome, SearchError> {
        let Some(db_path) = self.live_session_db_path(session_id) else {
            return Ok(deleted_catch_up_outcome());
        };
        let cancel_guard = self.acquire_session_cancel(session_id);
        if cancel_guard.token().is_cancelled() {
            return Ok(deleted_catch_up_outcome());
        }
        let Some(lineages) = self.read_lineages_for_live_session(session_id, &db_path)? else {
            return Ok(deleted_catch_up_outcome());
        };
        if !self.sync_lineages_if_live(session_id, &lineages)? {
            return Ok(deleted_catch_up_outcome());
        }
        let deadline = Instant::now().checked_add(budget.max_duration);
        let res = self
            .sync_conversation_batches(&ConversationSyncParams {
                session_id,
                conversation_id,
                db_path: &db_path,
                lineages: &lineages,
                target_frontier: None,
                max_entries: Some(budget.max_entries),
                max_bytes: Some(budget.max_bytes),
                allow_oversize_first: true,
                batch_max_entries: budget.max_entries,
                batch_max_bytes: budget.max_bytes,
                deadline,
                yield_between_batches: false,
                outer_cancel: None,
                session_cancel: cancel_guard.token(),
            })
            .map_err(SyncError::into_search_error)?;
        Ok(CatchUpOutcome {
            complete: res.stop == SyncStop::Complete,
            timed_out: res.stop == SyncStop::TimedOut,
            cancelled: res.stop == SyncStop::Cancelled,
            rewound: res.rewound,
            session_deleted: res.stop == SyncStop::SessionDeleted,
            entries_scanned: res.entries_scanned,
            documents_inserted: res.documents_inserted,
            revision: res.revision,
        })
    }

    /// Bounded synchronous catch-up across every segment of a lineage cut.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError`] if the search index or Session store cannot be read/written.
    pub fn catch_up_lineage(
        &self,
        session_id: &SessionId,
        scope: &ConversationHistoryScope,
        budget: CatchUpBudget,
    ) -> Result<CatchUpOutcome, SearchError> {
        let Some(db_path) = self.live_session_db_path(session_id) else {
            return Ok(deleted_catch_up_outcome());
        };
        let cancel_guard = self.acquire_session_cancel(session_id);
        if cancel_guard.token().is_cancelled() {
            return Ok(deleted_catch_up_outcome());
        }
        let Some(lineages) = self.read_lineages_for_live_session(session_id, &db_path)? else {
            return Ok(deleted_catch_up_outcome());
        };
        if !self.sync_lineages_if_live(session_id, &lineages)? {
            return Ok(deleted_catch_up_outcome());
        }

        let deadline = Instant::now().checked_add(budget.max_duration);
        let mut remaining_entries = budget.max_entries;
        let mut remaining_bytes = budget.max_bytes;
        let mut complete = true;
        let mut timed_out = false;
        let mut rewound = false;
        let mut entries_scanned = 0usize;
        let mut documents_inserted = 0usize;
        let mut revision = None;

        for segment in &scope.segments {
            if segment.entry_through == 0 {
                continue;
            }
            if cancel_guard.token().is_cancelled() || !self.is_session_live(session_id) {
                return Ok(CatchUpOutcome {
                    complete: false,
                    timed_out,
                    cancelled: false,
                    rewound,
                    session_deleted: true,
                    entries_scanned,
                    documents_inserted,
                    revision,
                });
            }
            let res = self
                .sync_conversation_batches(&ConversationSyncParams {
                    session_id,
                    conversation_id: &segment.conversation_id,
                    db_path: &db_path,
                    lineages: &lineages,
                    target_frontier: Some(segment.entry_through),
                    max_entries: Some(remaining_entries),
                    max_bytes: Some(remaining_bytes),
                    allow_oversize_first: entries_scanned == 0,
                    batch_max_entries: remaining_entries,
                    batch_max_bytes: remaining_bytes,
                    deadline,
                    yield_between_batches: false,
                    outer_cancel: None,
                    session_cancel: cancel_guard.token(),
                })
                .map_err(SyncError::into_search_error)?;
            entries_scanned = entries_scanned.saturating_add(res.entries_scanned);
            documents_inserted = documents_inserted.saturating_add(res.documents_inserted);
            rewound |= res.rewound;
            if res.revision.is_some() {
                revision = res.revision;
            }
            remaining_entries = remaining_entries.saturating_sub(res.entries_scanned);
            remaining_bytes = remaining_bytes.saturating_sub(res.bytes_scanned);
            if res.stop == SyncStop::SessionDeleted {
                return Ok(CatchUpOutcome {
                    complete: false,
                    timed_out,
                    cancelled: false,
                    rewound,
                    session_deleted: true,
                    entries_scanned,
                    documents_inserted,
                    revision,
                });
            }
            if res.stop != SyncStop::Complete {
                complete = false;
                timed_out |= res.stop == SyncStop::TimedOut;
                if res.stop == SyncStop::TimedOut
                    || res.stop == SyncStop::BudgetExhausted
                    || remaining_entries == 0
                    || (entries_scanned > 0 && remaining_bytes == 0)
                {
                    break;
                }
            }
        }

        Ok(CatchUpOutcome {
            complete,
            timed_out,
            cancelled: false,
            rewound,
            session_deleted: false,
            entries_scanned,
            documents_inserted,
            revision,
        })
    }

    /// Runs one cancellable, low-priority pass over queued dirty conversations and
    /// all live Sessions from catalog metadata (never scanning `sessions/` on disk).
    ///
    /// # Errors
    ///
    /// Returns [`SearchError`] on search index or store read failures.
    pub fn run_backfill_pass(
        &self,
        cancel: &CancellationToken,
        config: BackfillBatchConfig,
    ) -> Result<BackfillPassReport, SearchError> {
        let mut report = BackfillPassReport {
            sessions_visited: 0,
            conversations_scanned: 0,
            entries_scanned: 0,
            documents_inserted: 0,
            rewinds_repaired: 0,
            cancelled: false,
            complete: true,
            revision: None,
        };
        let mut ctx = BackfillContext {
            cancel,
            batch_max_entries: config.max_entries.max(1),
            batch_max_bytes: config.max_bytes,
            visited_sessions: HashSet::new(),
            visited_convs: HashSet::new(),
            synced_lineages: HashMap::new(),
            failed_sessions: HashSet::new(),
        };
        if self.backfill_dirty_items(&mut ctx, &mut report)? {
            report.sessions_visited = ctx.visited_sessions.len();
            return Ok(report);
        }
        self.backfill_live_sessions(&mut ctx, &mut report)?;
        report.sessions_visited = ctx.visited_sessions.len();
        Ok(report)
    }

    fn backfill_dirty_items(
        &self,
        ctx: &mut BackfillContext<'_>,
        report: &mut BackfillPassReport,
    ) -> Result<bool, SearchError> {
        let mut dirty_iter = self.drain_dirty().into_iter();
        while let Some((session_id, conversation_id)) = dirty_iter.next() {
            if ctx.cancel.is_cancelled() {
                self.requeue_dirty(
                    std::iter::once((session_id, conversation_id)).chain(dirty_iter),
                );
                report.cancelled = true;
                report.complete = false;
                return Ok(true);
            }
            if ctx.failed_sessions.contains(&session_id) {
                continue;
            }
            let Some(db_path) = self.live_session_db_path(&session_id) else {
                continue;
            };
            let cancel_guard = self.acquire_session_cancel(&session_id);
            if cancel_guard.token().is_cancelled() {
                continue;
            }
            if !ctx.synced_lineages.contains_key(&session_id) {
                let lineages = match self.read_lineages_for_live_session(&session_id, &db_path) {
                    Ok(Some(lineages)) => lineages,
                    Ok(None) => continue,
                    Err(error) => {
                        tracing::warn!(
                            %session_id,
                            %error,
                            "Skipping unreadable session store during search backfill"
                        );
                        report.complete = false;
                        ctx.failed_sessions.insert(session_id);
                        continue;
                    }
                };
                if !self.sync_lineages_if_live(&session_id, &lineages)? {
                    continue;
                }
                ctx.synced_lineages.insert(session_id.clone(), lineages);
            }
            ctx.visited_sessions.insert(session_id.clone());
            ctx.visited_convs
                .insert((session_id.clone(), conversation_id.clone()));
            let lineages = ctx
                .synced_lineages
                .get(&session_id)
                .map_or(&[][..], Vec::as_slice);
            let res = match self.sync_conversation_batches(&ConversationSyncParams {
                session_id: &session_id,
                conversation_id: &conversation_id,
                db_path: &db_path,
                lineages,
                target_frontier: None,
                max_entries: None,
                max_bytes: None,
                allow_oversize_first: true,
                batch_max_entries: ctx.batch_max_entries,
                batch_max_bytes: ctx.batch_max_bytes,
                deadline: None,
                yield_between_batches: true,
                outer_cancel: Some(ctx.cancel),
                session_cancel: cancel_guard.token(),
            }) {
                Ok(res) => res,
                Err(SyncError::Source(error)) => {
                    tracing::warn!(
                        %session_id,
                        %conversation_id,
                        %error,
                        "Skipping unreadable conversation during search backfill"
                    );
                    report.complete = false;
                    ctx.failed_sessions.insert(session_id);
                    continue;
                }
                Err(SyncError::Index(error)) => return Err(error),
            };
            record_backfill_result(report, &res);
            if res.stop == SyncStop::Cancelled {
                self.requeue_dirty(
                    std::iter::once((session_id, conversation_id)).chain(dirty_iter),
                );
                report.cancelled = true;
                report.complete = false;
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn backfill_live_sessions(
        &self,
        ctx: &mut BackfillContext<'_>,
        report: &mut BackfillPassReport,
    ) -> Result<(), SearchError> {
        let live_session_ids = self
            .live_catalog_snapshot()
            .ordered_live_session_ids()
            .to_vec();
        for session_id in live_session_ids {
            if ctx.cancel.is_cancelled() {
                report.cancelled = true;
                report.complete = false;
                return Ok(());
            }
            if ctx.failed_sessions.contains(&session_id) {
                continue;
            }
            let Some(db_path) = self.live_session_db_path(&session_id) else {
                continue;
            };
            let cancel_guard = self.acquire_session_cancel(&session_id);
            if cancel_guard.token().is_cancelled() {
                continue;
            }
            let lineages = match self.read_lineages_for_live_session(&session_id, &db_path) {
                Ok(Some(lineages)) => lineages,
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(
                        %session_id,
                        %error,
                        "Skipping unreadable session store during search backfill"
                    );
                    report.complete = false;
                    ctx.failed_sessions.insert(session_id);
                    continue;
                }
            };
            if !ctx.synced_lineages.contains_key(&session_id) {
                if !self.sync_lineages_if_live(&session_id, &lineages)? {
                    continue;
                }
                ctx.synced_lineages
                    .insert(session_id.clone(), lineages.clone());
            }
            ctx.visited_sessions.insert(session_id.clone());
            for lineage in &lineages {
                if ctx.cancel.is_cancelled() {
                    report.cancelled = true;
                    report.complete = false;
                    return Ok(());
                }
                if cancel_guard.token().is_cancelled() || !self.is_session_live(&session_id) {
                    break;
                }
                let conv_key = (session_id.clone(), lineage.conversation_id.clone());
                if !ctx.visited_convs.insert(conv_key) {
                    continue;
                }
                let res = match self.sync_conversation_batches(&ConversationSyncParams {
                    session_id: &session_id,
                    conversation_id: &lineage.conversation_id,
                    db_path: &db_path,
                    lineages: &lineages,
                    target_frontier: None,
                    max_entries: None,
                    max_bytes: None,
                    allow_oversize_first: true,
                    batch_max_entries: ctx.batch_max_entries,
                    batch_max_bytes: ctx.batch_max_bytes,
                    deadline: None,
                    yield_between_batches: true,
                    outer_cancel: Some(ctx.cancel),
                    session_cancel: cancel_guard.token(),
                }) {
                    Ok(res) => res,
                    Err(SyncError::Source(error)) => {
                        tracing::warn!(
                            %session_id,
                            conversation_id = %lineage.conversation_id,
                            %error,
                            "Skipping unreadable conversation during search backfill"
                        );
                        report.complete = false;
                        ctx.failed_sessions.insert(session_id.clone());
                        break;
                    }
                    Err(SyncError::Index(error)) => return Err(error),
                };
                record_backfill_result(report, &res);
                if res.stop == SyncStop::Cancelled {
                    report.cancelled = true;
                    report.complete = false;
                    return Ok(());
                }
                if res.stop == SyncStop::SessionDeleted {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Spawns a dedicated low-priority background thread that drains dirty commits
    /// and backfills historical live Sessions until cancelled or dropped.
    ///
    /// # Panics
    ///
    /// Panics if the OS refuses to spawn the background worker thread.
    #[must_use]
    pub fn spawn_background_worker(
        self: &Arc<Self>,
        config: BackfillBatchConfig,
    ) -> BackgroundSearchWorkerHandle {
        let cancel = CancellationToken::new();
        let worker_cancel = cancel.clone();
        let wake = Arc::clone(&self.wake);
        let worker_wake = Arc::clone(&wake);
        let weak = Arc::downgrade(self);

        let thread = thread::Builder::new()
            .name("rustx-search-backfill".to_owned())
            .spawn(move || {
                let mut observed_seq = worker_wake.current_seq();
                let mut pending_initial = true;
                while !worker_cancel.is_cancelled() {
                    let Some(index) = weak.upgrade() else {
                        return;
                    };
                    if pending_initial {
                        pending_initial = false;
                    } else {
                        observed_seq = worker_wake.wait_after(observed_seq, None);
                        if worker_cancel.is_cancelled() {
                            return;
                        }
                    }
                    match index.run_backfill_pass(&worker_cancel, config) {
                        Ok(report) => {
                            if report.cancelled {
                                return;
                            }
                        }
                        Err(error) => {
                            tracing::warn!(%error, "Conversation search backfill pass failed");
                            let _ = worker_wake
                                .wait_after(observed_seq, Some(BACKFILL_ERROR_RETRY_DELAY));
                        }
                    }
                }
            })
            .expect("spawn search backfill thread");

        BackgroundSearchWorkerHandle {
            cancel,
            wake,
            thread: Some(thread),
        }
    }

    /// Fences, cancels, and purges `session_id` from the search index if present.
    ///
    /// Returns `Ok(None)` without creating any file or directory when the index does
    /// not exist on disk and no writer connection is open. Fails closed (propagating
    /// any open/purge error) so deletion cleanup remains pending for restart retry.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError`] if an existing index cannot be opened or purged.
    pub fn purge_session(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<IndexRevision>, SearchError> {
        self.fence_deleting_session(session_id);
        let mut slot = self
            .writer
            .lock()
            .map_err(|_| SearchError::Unavailable("search writer lock poisoned".to_owned()))?;
        if slot.store.is_none() {
            match fs::symlink_metadata(&self.index_path) {
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => {
                    return Err(SearchError::Unavailable(format!(
                        "stat search index {}: {error}",
                        self.index_path.display()
                    )));
                }
            }
        }
        let store = if let Some(store) = slot.store.as_ref() {
            store
        } else {
            let opened = SearchIndexStore::open_or_create(&self.index_path)?;
            slot.store.insert(opened)
        };
        let rev = store.purge_session(session_id)?;
        Ok(Some(rev))
    }

    /// Atomically rebuilds `index.sqlite` with a fresh `index_epoch` and marks all
    /// currently live Sessions dirty for re-indexing.
    ///
    /// Because `apply_batch` validates live status against the catalog in addition
    /// to `deleted_sessions`, deleted Sessions cannot resurrect after a rebuild.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError`] if the atomic rebuild or reopen fails.
    pub fn rebuild(&self) -> Result<IndexRevision, SearchError> {
        let revision = {
            let mut slot = self
                .writer
                .lock()
                .map_err(|_| SearchError::Unavailable("search writer lock poisoned".to_owned()))?;
            slot.store = None;
            if let Ok(mut cached) = self.reader.lock() {
                *cached = None;
            }
            rebuild_atomically(&self.index_path)?;
            let store = SearchIndexStore::open_or_create(&self.index_path)?;
            let rev = store.current_revision()?;
            slot.store = Some(store);
            rev
        };
        let catalog = self.live_catalog_snapshot();
        {
            let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
            for sid in catalog.ordered_live_session_ids() {
                if !self.is_session_fenced(sid)
                    && let Some((_, active_conv, _)) = catalog.session_active_lineage_info(sid)
                {
                    dirty.insert((sid.clone(), active_conv));
                }
            }
        }
        self.wake.notify_all();
        Ok(revision)
    }

    #[cfg(test)]
    pub(crate) fn install_before_apply_gate(
        &self,
        gate: Option<Arc<crate::runtime::conversation_runtime::Gate>>,
    ) {
        *self
            .before_apply_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = gate;
    }

    #[cfg(test)]
    pub(crate) fn apply_batch_for_test(
        &self,
        batch: &IndexBatch,
    ) -> Result<BatchApplyOutcome, SearchError> {
        let mut slot = self
            .writer
            .lock()
            .map_err(|_| SearchError::Unavailable("search writer lock poisoned".to_owned()))?;
        let store = self.ensure_writer_open(&mut slot)?;
        store.apply_batch(batch, |sid| self.is_session_live(sid))
    }

    #[cfg(test)]
    pub(super) fn acquire_session_cancel_for_test(
        &self,
        session_id: &SessionId,
    ) -> (CancellationToken, impl Drop + '_) {
        let guard = self.acquire_session_cancel(session_id);
        let token = guard.token().clone();
        (token, guard)
    }

    fn with_readonly_store<T>(
        &self,
        f: impl FnOnce(&SearchIndexStore) -> Result<T, SearchError>,
    ) -> Result<T, SearchError> {
        let Ok(mut guard) = self.reader.try_lock() else {
            let store = SearchIndexStore::open_readonly(&self.index_path)?;
            return f(&store);
        };
        let current_id = FileIdentity::stat(&self.index_path);
        let needs_reopen = match (guard.as_ref(), current_id) {
            (Some(cached), Some(id)) => cached.file_id != id,
            _ => true,
        };
        if needs_reopen {
            *guard = None;
            let store = SearchIndexStore::open_readonly(&self.index_path)?;
            if let Some(file_id) = FileIdentity::stat(&self.index_path) {
                *guard = Some(CachedReader { file_id, store });
            } else {
                return f(&store);
            }
        }
        let result = f(&guard.as_ref().expect("cached reader initialized").store);
        if matches!(
            result,
            Err(SearchError::IndexCorrupt(_)
                | SearchError::IncompatibleFormat(_)
                | SearchError::Unavailable(_))
        ) {
            *guard = None;
        }
        result
    }

    fn ensure_writer_open<'a>(
        &self,
        slot: &'a mut WriterSlot,
    ) -> Result<&'a SearchIndexStore, SearchError> {
        if slot.store.is_none() {
            let store = SearchIndexStore::open_or_rebuild(&self.index_path)?;
            slot.store = Some(store);
        }
        Ok(slot.store.as_ref().expect("writer store initialized"))
    }

    fn live_catalog_snapshot(&self) -> Arc<CatalogLiveIndex> {
        Arc::clone(
            &self
                .live_catalog
                .read()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    fn is_session_live(&self, session_id: &SessionId) -> bool {
        if self.is_session_fenced(session_id) {
            return false;
        }
        self.live_catalog_snapshot().is_session_live(session_id)
    }

    fn live_session_db_path(&self, session_id: &SessionId) -> Option<PathBuf> {
        if self.is_session_fenced(session_id) {
            return None;
        }
        self.live_catalog_snapshot()
            .session_database_path(session_id)
            .map(Path::to_path_buf)
    }

    fn acquire_session_cancel(&self, session_id: &SessionId) -> SessionCancelGuard<'_> {
        let mut state = self.fences.write().unwrap_or_else(PoisonError::into_inner);
        let fenced = state.fenced_sessions.contains(session_id);
        let (epoch, token) = if let Some(entry) = state.session_cancels.get_mut(session_id) {
            if fenced {
                entry.token.cancel();
            }
            entry.waiters = entry.waiters.saturating_add(1);
            (entry.epoch, entry.token.clone())
        } else {
            let epoch = state.next_cancel_epoch;
            state.next_cancel_epoch = state.next_cancel_epoch.wrapping_add(1);
            let token = CancellationToken::new();
            if fenced {
                token.cancel();
            }
            state.session_cancels.insert(
                session_id.clone(),
                SessionCancelEntry {
                    epoch,
                    token: token.clone(),
                    waiters: 1,
                },
            );
            (epoch, token)
        };
        SessionCancelGuard {
            fences: &self.fences,
            session_id: session_id.clone(),
            epoch,
            token,
        }
    }

    fn drain_dirty(&self) -> Vec<(SessionId, ConversationId)> {
        let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *dirty).into_iter().collect()
    }

    fn requeue_dirty(&self, items: impl IntoIterator<Item = (SessionId, ConversationId)>) {
        let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        for (sid, cid) in items {
            if !self.is_session_fenced(&sid) {
                dirty.insert((sid, cid));
            }
        }
    }

    fn read_lineages_for_live_session(
        &self,
        session_id: &SessionId,
        db_path: &Path,
    ) -> Result<Option<Vec<PhysicalConversationLineage>>, SearchError> {
        if !db_path.exists() {
            if !self.is_session_live(session_id) {
                return Ok(None);
            }
            return Ok(Some(Vec::new()));
        }
        match SqliteConversationStore::physical_conversation_lineages(db_path) {
            Ok(lineages) => Ok(Some(lineages)),
            Err(error) => {
                if self.is_session_live(session_id) {
                    Err(map_store_error(
                        &error,
                        "read physical conversation lineages",
                    ))
                } else {
                    Ok(None)
                }
            }
        }
    }

    fn sync_lineages_if_live(
        &self,
        session_id: &SessionId,
        lineages: &[PhysicalConversationLineage],
    ) -> Result<bool, SearchError> {
        if lineages.is_empty() {
            return Ok(self.is_session_live(session_id));
        }
        if !self.is_session_live(session_id) {
            return Ok(false);
        }
        let edges: Vec<LineageEdge> = lineages
            .iter()
            .map(|lineage| LineageEdge {
                conversation_id: lineage.conversation_id.clone(),
                parent_conversation_id: lineage.parent_conversation_id.clone(),
                parent_through_entry: lineage.parent_through_entry,
                retired: lineage.retired,
            })
            .collect();
        let mut slot = self
            .writer
            .lock()
            .map_err(|_| SearchError::Unavailable("search writer lock poisoned".to_owned()))?;
        let store = self.ensure_writer_open(&mut slot)?;
        let _ = store.upsert_conversation_lineages_if_live(session_id, &edges, |sid| {
            self.is_session_live(sid)
        })?;
        Ok(self.is_session_live(session_id))
    }

    fn read_cursor_snapshot(
        &self,
        session_id: &SessionId,
        conversation_id: &ConversationId,
    ) -> Result<(String, u64, u64), SearchError> {
        let mut slot = self
            .writer
            .lock()
            .map_err(|_| SearchError::Unavailable("search writer lock poisoned".to_owned()))?;
        let store = self.ensure_writer_open(&mut slot)?;
        let rev = store.current_revision()?;
        let cursor = store.cursor_state(session_id, conversation_id)?;
        Ok(match cursor {
            Some(state) if state.index_epoch == rev.index_epoch => {
                (rev.index_epoch, state.examined_through, state.generation)
            }
            _ => (rev.index_epoch, 0, 0),
        })
    }

    fn commit_rewind(
        &self,
        session_id: &SessionId,
        conversation_id: &ConversationId,
        expected_epoch: &str,
        expected_generation: u64,
        new_through: u64,
    ) -> Result<RewindOutcome, SearchError> {
        let mut slot = self
            .writer
            .lock()
            .map_err(|_| SearchError::Unavailable("search writer lock poisoned".to_owned()))?;
        let store = self.ensure_writer_open(&mut slot)?;
        store.rewind_conversation(
            session_id,
            conversation_id,
            expected_epoch,
            expected_generation,
            new_through,
        )
    }

    fn commit_batch(
        &self,
        batch: &IndexBatch,
        current_through: u64,
        current_generation: u64,
        current_epoch: &str,
    ) -> Result<BatchCommitResult, SearchError> {
        #[cfg(test)]
        let gate = self
            .before_apply_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        #[cfg(test)]
        if let Some(gate) = gate {
            gate.enter();
        }
        let mut slot = self
            .writer
            .lock()
            .map_err(|_| SearchError::Unavailable("search writer lock poisoned".to_owned()))?;
        let store = self.ensure_writer_open(&mut slot)?;
        match store.apply_batch(batch, |sid| self.is_session_live(sid))? {
            BatchApplyOutcome::Applied {
                examined_through,
                inserted_documents,
                revision,
            } => Ok(BatchCommitResult {
                cursor_through: examined_through,
                expected_generation: current_generation,
                index_epoch: current_epoch.to_owned(),
                session_deleted: false,
                applied: true,
                inserted_documents,
                revision: Some(revision),
            }),
            BatchApplyOutcome::AlreadyCovered { current_through }
            | BatchApplyOutcome::GapRejected { current_through } => Ok(BatchCommitResult {
                cursor_through: current_through,
                expected_generation: current_generation,
                index_epoch: current_epoch.to_owned(),
                session_deleted: false,
                applied: false,
                inserted_documents: 0,
                revision: None,
            }),
            BatchApplyOutcome::StaleGeneration { current_generation } => {
                let cursor = store.cursor_state(&batch.session_id, &batch.conversation_id)?;
                Ok(BatchCommitResult {
                    cursor_through: cursor.map_or(current_through, |c| c.examined_through),
                    expected_generation: current_generation,
                    index_epoch: current_epoch.to_owned(),
                    session_deleted: false,
                    applied: false,
                    inserted_documents: 0,
                    revision: None,
                })
            }
            BatchApplyOutcome::StaleEpoch => {
                let rev = store.current_revision()?;
                let cursor = store.cursor_state(&batch.session_id, &batch.conversation_id)?;
                Ok(BatchCommitResult {
                    cursor_through: cursor
                        .as_ref()
                        .filter(|c| c.index_epoch == rev.index_epoch)
                        .map_or(0, |c| c.examined_through),
                    expected_generation: cursor
                        .as_ref()
                        .filter(|c| c.index_epoch == rev.index_epoch)
                        .map_or(0, |c| c.generation),
                    index_epoch: rev.index_epoch,
                    session_deleted: false,
                    applied: false,
                    inserted_documents: 0,
                    revision: None,
                })
            }
            BatchApplyOutcome::SessionDeleted => Ok(BatchCommitResult {
                cursor_through: current_through,
                expected_generation: current_generation,
                index_epoch: current_epoch.to_owned(),
                session_deleted: true,
                applied: false,
                inserted_documents: 0,
                revision: None,
            }),
        }
    }

    fn sync_conversation_batches(
        &self,
        params: &ConversationSyncParams<'_>,
    ) -> Result<ConversationSyncResult, SyncError> {
        let mut result = ConversationSyncResult::default();
        if let Some(stop) = self.check_cancel_or_deleted(params) {
            result.stop = stop;
            return Ok(result);
        }

        let (index_epoch, through, generation) = self
            .read_cursor_snapshot(params.session_id, params.conversation_id)
            .map_err(SyncError::Index)?;
        let mut cursor = SyncCursor {
            index_epoch,
            through,
            generation,
            stale_retries: 0,
        };

        loop {
            if let Some(stop) = self.check_cancel_or_deleted(params) {
                result.stop = stop;
                return Ok(result);
            }
            if params
                .target_frontier
                .is_some_and(|tf| cursor.through >= tf)
            {
                result.stop = SyncStop::Complete;
                return Ok(result);
            }
            if let Some(stop) = check_sync_budget(params, &result) {
                result.stop = stop;
                return Ok(result);
            }
            let remaining = params
                .max_entries
                .map(|limit| limit.saturating_sub(result.entries_scanned));
            let batch_limit = remaining
                .map_or(params.batch_max_entries, |rem| {
                    rem.min(params.batch_max_entries)
                })
                .max(1);
            let batch_max_bytes = params.max_bytes.map_or(params.batch_max_bytes, |limit| {
                limit
                    .saturating_sub(result.bytes_scanned)
                    .min(params.batch_max_bytes)
            });

            let Some(page) = self
                .scan_one_page(params, cursor.through, batch_limit, batch_max_bytes)
                .map_err(SyncError::Source)?
            else {
                result.stop = SyncStop::SessionDeleted;
                return Ok(result);
            };
            let effective_target = params
                .target_frontier
                .map_or(page.physical_frontier, |t| t.min(page.physical_frontier));

            if page.rewound {
                if let Some(stop) = self.handle_rewind_page(
                    params,
                    &mut cursor,
                    page.physical_frontier,
                    effective_target,
                    &mut result,
                )? {
                    result.stop = stop;
                    return Ok(result);
                }
                continue;
            }
            if cursor.through >= effective_target {
                result.stop = SyncStop::Complete;
                return Ok(result);
            }
            if page.examined_through <= cursor.through {
                return Ok(result);
            }
            if let Some(stop) = self.handle_forward_page(
                params,
                &mut cursor,
                &page,
                batch_limit,
                effective_target,
                &mut result,
            )? {
                result.stop = stop;
                return Ok(result);
            }
            if params.yield_between_batches {
                thread::yield_now();
            }
        }
    }

    fn check_cancel_or_deleted(&self, params: &ConversationSyncParams<'_>) -> Option<SyncStop> {
        if params
            .outer_cancel
            .is_some_and(CancellationToken::is_cancelled)
        {
            return Some(SyncStop::Cancelled);
        }
        if params.session_cancel.is_cancelled() || !self.is_session_live(params.session_id) {
            return Some(SyncStop::SessionDeleted);
        }
        None
    }

    fn scan_one_page(
        &self,
        params: &ConversationSyncParams<'_>,
        after_entry_id: u64,
        batch_limit: usize,
        batch_max_bytes: usize,
    ) -> Result<Option<rustx_durable::history::PhysicalMessageScanPage>, SearchError> {
        let reader = match SqliteConversationStore::open_physical_reader(
            params.conversation_id.clone(),
            params.db_path,
        ) {
            Ok(store) => store,
            Err(error) => {
                return if self.is_session_live(params.session_id) {
                    Err(map_store_error(&error, "open physical conversation reader"))
                } else {
                    Ok(None)
                };
            }
        };
        reader
            .scan_physical_messages_through(
                after_entry_id,
                params.target_frontier,
                batch_limit,
                batch_max_bytes,
            )
            .map(Some)
            .map_err(|error| map_store_error(&error, "scan physical conversation messages"))
    }

    fn handle_rewind_page(
        &self,
        params: &ConversationSyncParams<'_>,
        cursor: &mut SyncCursor,
        physical_frontier: u64,
        effective_target: u64,
        result: &mut ConversationSyncResult,
    ) -> Result<Option<SyncStop>, SyncError> {
        match self
            .commit_rewind(
                params.session_id,
                params.conversation_id,
                &cursor.index_epoch,
                cursor.generation,
                physical_frontier,
            )
            .map_err(SyncError::Index)?
        {
            RewindOutcome::Rewound {
                examined_through,
                generation,
                revision,
                ..
            } => {
                cursor.through = examined_through;
                cursor.generation = generation;
                cursor.stale_retries = 0;
                result.rewound = true;
                result.revision = Some(revision);
                Ok((effective_target <= cursor.through).then_some(SyncStop::Complete))
            }
            RewindOutcome::NotAhead { .. } => {
                let (epoch, through, generation) = self
                    .read_cursor_snapshot(params.session_id, params.conversation_id)
                    .map_err(SyncError::Index)?;
                cursor.index_epoch = epoch;
                cursor.through = through;
                cursor.generation = generation;
                Ok(None)
            }
            RewindOutcome::StaleEpoch => {
                cursor.stale_retries += 1;
                if cursor.stale_retries > MAX_CONCURRENT_RETRY_ATTEMPTS {
                    return Err(SyncError::Index(SearchError::Unavailable(
                        "exceeded retry budget during concurrent rewind/rebuild".to_owned(),
                    )));
                }
                if !self
                    .sync_lineages_if_live(params.session_id, params.lineages)
                    .map_err(SyncError::Index)?
                {
                    return Ok(Some(SyncStop::SessionDeleted));
                }
                let (epoch, through, generation) = self
                    .read_cursor_snapshot(params.session_id, params.conversation_id)
                    .map_err(SyncError::Index)?;
                cursor.index_epoch = epoch;
                cursor.through = through;
                cursor.generation = generation;
                Ok(None)
            }
            RewindOutcome::StaleGeneration { .. } => {
                cursor.stale_retries += 1;
                if cursor.stale_retries > MAX_CONCURRENT_RETRY_ATTEMPTS {
                    return Err(SyncError::Index(SearchError::Unavailable(
                        "exceeded retry budget during concurrent rewind/rebuild".to_owned(),
                    )));
                }
                let (epoch, through, generation) = self
                    .read_cursor_snapshot(params.session_id, params.conversation_id)
                    .map_err(SyncError::Index)?;
                cursor.index_epoch = epoch;
                cursor.through = through;
                cursor.generation = generation;
                Ok(None)
            }
            RewindOutcome::SessionDeleted => Ok(Some(SyncStop::SessionDeleted)),
        }
    }

    fn handle_forward_page(
        &self,
        params: &ConversationSyncParams<'_>,
        cursor: &mut SyncCursor,
        page: &rustx_durable::history::PhysicalMessageScanPage,
        batch_limit: usize,
        effective_target: u64,
        result: &mut ConversationSyncResult,
    ) -> Result<Option<SyncStop>, SyncError> {
        let mut documents = Vec::new();
        let mut excluded_tool_occurrences = Vec::new();
        for record in &page.records {
            if let Some(occ) = excluded_recall_tool_occurrence(record) {
                excluded_tool_occurrences.push(occ);
            } else {
                documents.extend(extract_documents(params.session_id, record));
            }
        }
        let batch = IndexBatch {
            session_id: params.session_id.clone(),
            conversation_id: params.conversation_id.clone(),
            index_epoch: cursor.index_epoch.clone(),
            expected_generation: cursor.generation,
            after_entry_id: cursor.through,
            examined_through: page.examined_through,
            documents,
            excluded_tool_occurrences,
        };
        let outcome = self
            .commit_batch(
                &batch,
                cursor.through,
                cursor.generation,
                &cursor.index_epoch,
            )
            .map_err(SyncError::Index)?;
        if outcome.session_deleted {
            return Ok(Some(SyncStop::SessionDeleted));
        }
        let epoch_changed = outcome.index_epoch != cursor.index_epoch;
        cursor.through = outcome.cursor_through;
        cursor.generation = outcome.expected_generation;
        cursor.index_epoch = outcome.index_epoch;

        if outcome.applied {
            cursor.stale_retries = 0;
            let scanned = if page.records.is_empty() {
                let span = page.examined_through.saturating_sub(page.after_entry_id);
                usize::try_from(span).unwrap_or(usize::MAX).min(batch_limit)
            } else {
                page.records.len()
            };
            result.entries_scanned = result.entries_scanned.saturating_add(scanned);
            result.bytes_scanned = result.bytes_scanned.saturating_add(page.bytes_scanned);
            result.documents_inserted = result
                .documents_inserted
                .saturating_add(outcome.inserted_documents);
            if outcome.revision.is_some() {
                result.revision = outcome.revision;
            }
            if cursor.through >= effective_target {
                return Ok(Some(SyncStop::Complete));
            }
            if params.max_bytes.is_some() && page.truncated_by_bytes {
                return Ok(Some(SyncStop::BudgetExhausted));
            }
            return Ok(None);
        } else if epoch_changed {
            cursor.stale_retries += 1;
            if cursor.stale_retries > MAX_CONCURRENT_RETRY_ATTEMPTS {
                return Err(SyncError::Index(SearchError::Unavailable(
                    "exceeded retry budget during concurrent index rebuild".to_owned(),
                )));
            }
            if !self
                .sync_lineages_if_live(params.session_id, params.lineages)
                .map_err(SyncError::Index)?
            {
                return Ok(Some(SyncStop::SessionDeleted));
            }
            return Ok(None);
        }

        Ok((cursor.through >= effective_target).then_some(SyncStop::Complete))
    }
}

/// Arms asynchronous search-index notifications for one live `ConversationRuntime`.
///
/// Never performs SQLite I/O on the observation delivery path.
pub fn arm_search_indexing(
    index: Weak<ConversationSearchIndex>,
    session_id: SessionId,
    conversation_id: ConversationId,
    runtime: &ConversationRuntime,
) {
    let mut observations = match runtime.session_observation_metadata() {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%session_id, %error, "Conversation search subscription failed");
            return;
        }
    };
    tokio::spawn(async move {
        let mut last_seen = 0_u64;
        loop {
            let metadata = observations.borrow_and_update().clone();
            if metadata.last_canonical_position > last_seen {
                let Some(index) = index.upgrade() else {
                    return;
                };
                index.notify_committed(session_id.clone(), conversation_id.clone());
                last_seen = metadata.last_canonical_position;
            }
            if metadata.closed || observations.changed().await.is_err() {
                return;
            }
        }
    });
}

/// Offline deletion cleanup helper that purges `session_id` only if
/// `<runtime_root>/search/index.sqlite` already exists on disk.
///
/// Returns `Ok(())` without creating any files or directories when absent, and
/// fails closed on any open or purge error so deletion cleanup remains pending.
///
/// # Errors
///
/// Returns [`io::Error`] if an existing search index cannot be opened or purged.
pub fn purge_session_if_present(runtime_root: &Path, session_id: &SessionId) -> io::Result<()> {
    let index_path = runtime_root.join("search").join("index.sqlite");
    match fs::symlink_metadata(&index_path) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    let store = SearchIndexStore::open_or_create(&index_path)
        .map_err(|error| io::Error::other(error.to_string()))?;
    store
        .purge_session(session_id)
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(())
}

fn check_sync_budget(
    params: &ConversationSyncParams<'_>,
    result: &ConversationSyncResult,
) -> Option<SyncStop> {
    if params.deadline.is_some_and(|d| Instant::now() >= d) {
        return Some(SyncStop::TimedOut);
    }
    if params
        .max_entries
        .is_some_and(|limit| result.entries_scanned >= limit)
    {
        return Some(SyncStop::BudgetExhausted);
    }
    let any_scanned = result.entries_scanned > 0 || !params.allow_oversize_first;
    if any_scanned
        && params
            .max_bytes
            .is_some_and(|limit| result.bytes_scanned >= limit)
    {
        return Some(SyncStop::BudgetExhausted);
    }
    None
}

fn record_backfill_result(report: &mut BackfillPassReport, res: &ConversationSyncResult) {
    report.conversations_scanned = report.conversations_scanned.saturating_add(1);
    report.entries_scanned = report.entries_scanned.saturating_add(res.entries_scanned);
    report.documents_inserted = report
        .documents_inserted
        .saturating_add(res.documents_inserted);
    if res.rewound {
        report.rewinds_repaired = report.rewinds_repaired.saturating_add(1);
    }
    if res.revision.is_some() {
        report.revision.clone_from(&res.revision);
    }
}

fn uninitialized_revision() -> IndexRevision {
    IndexRevision {
        index_epoch: String::new(),
        revision: 0,
    }
}

fn empty_page(revision: IndexRevision) -> SearchPage {
    SearchPage {
        revision,
        total_unique_messages: 0,
        by_month: std::collections::BTreeMap::new(),
        relaxed_applied: false,
        hits: Vec::new(),
        has_more: false,
    }
}

fn zero_term_report(revision: IndexRevision, terms: &[String]) -> TermFrequencyReport {
    let counts = terms.iter().map(|term| (term.clone(), 0)).collect();
    TermFrequencyReport { revision, counts }
}

fn deleted_catch_up_outcome() -> CatchUpOutcome {
    CatchUpOutcome {
        complete: false,
        timed_out: false,
        cancelled: false,
        rewound: false,
        session_deleted: true,
        entries_scanned: 0,
        documents_inserted: 0,
        revision: None,
    }
}

fn map_store_error(error: &ConversationStoreError, context: &str) -> SearchError {
    match error {
        ConversationStoreError::InvalidReference(_)
        | ConversationStoreError::ConversationIdMismatch { .. }
        | ConversationStoreError::RequestNotFound(_) => {
            SearchError::Unavailable(format!("{context}: {error}"))
        }
        _ => SearchError::TransientStorage(format!("{context}: {error}")),
    }
}

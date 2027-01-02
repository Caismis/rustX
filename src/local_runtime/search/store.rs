use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rusqlite::config::DbConfig;
use rusqlite::functions::FunctionFlags;
use rusqlite::types::Value;
use rusqlite::{Connection, ErrorCode, OpenFlags, TransactionBehavior, params, params_from_iter};
use rustx_identity::{ConversationId, MessageId, SessionId, SessionNodeId, ToolCallId, ToolId};
use rustx_session::history::{
    CompactionRetirement, ConversationHistoryScope, LineageSegment, RetiredPartition,
};
use rustx_transcript::message::types::ContentBlockIndex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::query::{compile_query, compile_single_term};
use super::text::{
    DEFAULT_EXCERPT_MAX_CHARS, HIGHLIGHT_END_SENTINEL, HIGHLIGHT_START_SENTINEL,
    build_plain_excerpt, split_cjk,
};
use super::types::{
    BatchApplyOutcome, ConversationSearchScope, CrossSessionSearchScope, CursorState,
    DocumentPartKind, IndexBatch, IndexRevision, LineageCoverage, LineageEdge, LineageVisibility,
    PrecheckCandidateRow, PrecheckTermLookup, PrecheckTermMatch, QueryPolicy, RankingMode,
    RetirementFilter, RewindOutcome, SearchError, SearchHit, SearchMessageRole, SearchPage,
    SearchQueryRequest, SearchScope, TermFrequencyReport, ToolOccurrenceAnchor,
};

/// SQLite `application_id` stamp identifying a rustX conversation search index (`"RXSI"`).
pub const APPLICATION_ID: i32 = 0x5258_5349;

/// SQLite `user_version` stamp for the current search index schema.
pub const USER_VERSION: i32 = 1;

/// Logical index format identity stored in `index_meta`.
pub const FORMAT_ID: &str = "rustx-search-index/v1";

/// Tokenizer and text-normalization rule identity stored in `index_meta`.
pub const TOKENIZER_ID: &str = "unicode61-cjk-gap-v1";

const DEFAULT_BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const READ_BUSY_TIMEOUT: Duration = Duration::from_millis(50);
const INTERRUPT_STEPS: i32 = 128;
const MILLIS_PER_DAY: f64 = 86_400_000.0;

const EXPECTED_TABLES: &[&str] = &[
    "conversation_lineage",
    "cursors",
    "deleted_sessions",
    "documents",
    "documents_fts",
    "documents_fts_config",
    "documents_fts_data",
    "documents_fts_docsize",
    "documents_fts_idx",
    "index_meta",
];

const EXPECTED_TRIGGERS: &[&str] = &["documents_ad", "documents_ai", "documents_au"];

const SCHEMA_SQL: &str = "
CREATE TABLE index_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;

CREATE TABLE documents (
    session_id TEXT NOT NULL,
    source_conversation_id TEXT NOT NULL,
    entry_id INTEGER NOT NULL,
    message_ordinal INTEGER NOT NULL,
    message_id TEXT NOT NULL,
    anchor_message_id TEXT NOT NULL,
    committed_at_ms INTEGER NOT NULL,
    role TEXT NOT NULL,
    part_kind TEXT NOT NULL,
    part_index INTEGER NOT NULL,
    tool_name TEXT,
    tool_id TEXT,
    tool_call_id TEXT,
    tool_occurrence_assistant_message_id TEXT,
    tool_occurrence_block_index INTEGER,
    indexed_text TEXT NOT NULL,
    UNIQUE(session_id, source_conversation_id, entry_id, part_kind, part_index)
) STRICT;

CREATE INDEX documents_session_conv_entry_idx
    ON documents(session_id, source_conversation_id, entry_id);
CREATE INDEX documents_session_ordinal_idx
    ON documents(session_id, source_conversation_id, message_ordinal);
CREATE INDEX documents_session_time_idx
    ON documents(session_id, committed_at_ms);

CREATE VIRTUAL TABLE documents_fts USING fts5(
    indexed_text,
    content='documents',
    content_rowid='rowid',
    tokenize='unicode61'
);

CREATE TRIGGER documents_ai AFTER INSERT ON documents BEGIN
    INSERT INTO documents_fts(rowid, indexed_text) VALUES (new.rowid, new.indexed_text);
END;
CREATE TRIGGER documents_ad AFTER DELETE ON documents BEGIN
    INSERT INTO documents_fts(documents_fts, rowid, indexed_text) VALUES ('delete', old.rowid, old.indexed_text);
END;
CREATE TRIGGER documents_au AFTER UPDATE ON documents BEGIN
    INSERT INTO documents_fts(documents_fts, rowid, indexed_text) VALUES ('delete', old.rowid, old.indexed_text);
    INSERT INTO documents_fts(rowid, indexed_text) VALUES (new.rowid, new.indexed_text);
END;

CREATE TABLE cursors (
    session_id TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    index_epoch TEXT NOT NULL,
    examined_through INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    PRIMARY KEY(session_id, conversation_id)
) STRICT;

CREATE TABLE conversation_lineage (
    session_id TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    parent_conversation_id TEXT,
    parent_through_entry INTEGER,
    retired INTEGER NOT NULL,
    PRIMARY KEY(session_id, conversation_id)
) STRICT;

CREATE INDEX conversation_lineage_parent_idx
    ON conversation_lineage(session_id, parent_conversation_id);

CREATE TABLE deleted_sessions (
    session_id TEXT PRIMARY KEY
) STRICT;
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(not(unix))]
    created: std::time::SystemTime,
}

impl FileIdentity {
    fn stat(path: &Path) -> Option<Self> {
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
                created: metadata.created().ok()?,
            })
        }
    }
}

/// Rebuildable SQLite FTS5 conversation search index.
///
/// All SQLite handles remain private; public methods accept and return domain types only.
pub struct SearchIndexStore {
    connection: Mutex<Connection>,
    read_only: bool,
    file_id: FileIdentity,
}

/// Physical interval delivered directly from a successful session commit.
#[derive(Clone, Copy)]
pub(super) struct CommittedBatch<'a> {
    pub session_id: &'a SessionId,
    pub conversation_id: &'a ConversationId,
    pub after_entry_id: u64,
    pub examined_through: u64,
    pub documents: &'a [super::types::ExtractedSearchDocument],
    pub excluded_tool_occurrences: &'a [ToolOccurrenceAnchor],
    /// Only a newly created root can seed lineage without reading the session.
    pub fresh_root: bool,
}

impl<'a> From<&'a IndexBatch> for CommittedBatch<'a> {
    fn from(batch: &'a IndexBatch) -> Self {
        Self {
            session_id: &batch.session_id,
            conversation_id: &batch.conversation_id,
            after_entry_id: batch.after_entry_id,
            examined_through: batch.examined_through,
            documents: &batch.documents,
            excluded_tool_occurrences: &batch.excluded_tool_occurrences,
            fresh_root: false,
        }
    }
}

impl SearchIndexStore {
    /// Opens an existing search index or creates a new one with strict permissions.
    ///
    /// Never overwrites an incompatible or corrupt database.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError::IncompatibleFormat`], [`SearchError::IndexCorrupt`],
    /// [`SearchError::TransientStorage`], or [`SearchError::Unavailable`].
    pub fn open_or_create(path: &Path) -> Result<Self, SearchError> {
        Self::open_or_create_with_timeout(path, DEFAULT_BUSY_TIMEOUT)
    }

    pub(super) fn open_or_create_with_timeout(
        path: &Path,
        busy_timeout: Duration,
    ) -> Result<Self, SearchError> {
        ensure_private_parent(path)?;
        if !path
            .try_exists()
            .map_err(|error| SearchError::TransientStorage(error.to_string()))?
        {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let staging = tempfile::NamedTempFile::new_in(parent)
                .map_err(|error| SearchError::TransientStorage(error.to_string()))?
                .into_temp_path();
            // Close SQLite before publishing so the schema is checkpointed into the main file.
            drop(Self::open_writer(&staging, busy_timeout)?);
            match staging.persist_noclobber(path) {
                Ok(()) => {}
                Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(SearchError::TransientStorage(error.to_string())),
            }
        }
        ensure_private_file(path)?;
        Self::open_writer(path, busy_timeout)?.checked()
    }

    fn open_writer(path: &Path, busy_timeout: Duration) -> Result<Self, SearchError> {
        let file_id = FileIdentity::stat(path)
            .ok_or_else(|| SearchError::Unavailable("search index is missing".into()))?;
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE;
        let mut connection = Connection::open_with_flags(path, flags)
            .map_err(|error| map_sqlite_error(&error, "open search index"))?;
        configure_busy_and_pragmas(&connection, busy_timeout, false)?;

        let is_fresh = retry_sqlite_busy(busy_timeout, "probe search index header", || {
            probe_is_fresh_raw(&connection)
        })?;
        if is_fresh {
            retry_sqlite_busy(busy_timeout, "enable WAL on search index", || {
                connection.execute_batch("PRAGMA journal_mode = WAL;")
            })?;
            init_or_validate_immediate(&mut connection, busy_timeout)?;
        } else {
            validate_schema_snapshot(&mut connection)?;
            retry_sqlite_busy(busy_timeout, "ensure WAL on search index", || {
                connection.execute_batch("PRAGMA journal_mode = WAL;")
            })?;
        }

        register_functions(&connection)?;
        if busy_timeout != DEFAULT_BUSY_TIMEOUT {
            connection
                .busy_timeout(DEFAULT_BUSY_TIMEOUT)
                .map_err(|error| map_sqlite_error(&error, "restore search writer wait"))?;
        }
        Ok(Self {
            connection: Mutex::new(connection),
            read_only: false,
            file_id,
        })
    }

    /// Opens an existing search index, atomically rebuilding it only when missing, incompatible, or corrupt.
    ///
    /// Never removes or replaces a live database on [`SearchError::TransientStorage`].
    ///
    /// # Errors
    ///
    /// Propagates transient storage or availability errors without modifying `path`.
    pub fn open_or_rebuild(path: &Path) -> Result<Self, SearchError> {
        match Self::open_or_create(path) {
            Ok(store) => Ok(store),
            Err(SearchError::IncompatibleFormat(_) | SearchError::IndexCorrupt(_)) => {
                rebuild_atomically(path)?;
                Self::open_or_create(path)
            }
            Err(other) => Err(other),
        }
    }

    /// Opens an existing search index strictly read-only without checkpointing on close.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError`] if the file is missing, incompatible, corrupt, or locked.
    pub fn open_readonly(path: &Path) -> Result<Self, SearchError> {
        Self::open_readonly_until(path, None)
    }

    pub(super) fn open_readonly_until(
        path: &Path,
        deadline: Option<Instant>,
    ) -> Result<Self, SearchError> {
        let file_id = FileIdentity::stat(path)
            .ok_or_else(|| SearchError::Unavailable("search index is missing".into()))?;
        let mut connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|error| map_sqlite_error(&error, "open read-only search index"))?;
        connection
            .set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
            .map_err(|error| map_sqlite_error(&error, "disable checkpoint on close"))?;
        let timeout = busy_timeout(deadline).min(READ_BUSY_TIMEOUT);
        configure_busy_and_pragmas(&connection, timeout, true)?;
        validate_schema_snapshot(&mut connection)?;
        register_functions(&connection)?;
        if timeout != READ_BUSY_TIMEOUT {
            connection
                .busy_timeout(READ_BUSY_TIMEOUT)
                .map_err(|error| map_sqlite_error(&error, "restore search read timeout"))?;
        }
        Ok(Self {
            connection: Mutex::new(connection),
            read_only: true,
            file_id,
        })
    }

    /// Returns the current monotonic [`IndexRevision`].
    ///
    /// # Errors
    ///
    /// Returns [`SearchError`] if metadata cannot be read or is corrupt.
    pub fn current_revision(&self) -> Result<IndexRevision, SearchError> {
        let conn = self.lock_conn()?;
        read_revision(&conn)
    }

    /// Returns the current ingestion cursor for `(session_id, conversation_id)`, if present.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError`] if the query fails or stored values are corrupt.
    pub fn cursor_state(
        &self,
        session_id: &SessionId,
        conversation_id: &ConversationId,
    ) -> Result<Option<CursorState>, SearchError> {
        let conn = self.lock_conn()?;
        let row = conn
            .query_row(
                "SELECT index_epoch, examined_through, generation
                 FROM cursors
                 WHERE session_id = ?1 AND conversation_id = ?2",
                params![session_id.as_str(), conversation_id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(|error| map_sqlite_error(&error, "read cursor state"))?;
        match row {
            None => Ok(None),
            Some((index_epoch, examined_through, generation)) => Ok(Some(CursorState {
                index_epoch,
                examined_through: to_u64(examined_through, "cursor examined_through")?,
                generation: to_u64(generation, "cursor generation")?,
            })),
        }
    }

    pub(crate) fn current_revision_and_cursor_with_interrupt(
        &self,
        session_id: &SessionId,
        conversation_id: &ConversationId,
        interrupt: Option<&InterruptCondition>,
    ) -> Result<(String, u64, u64), SearchError> {
        if interrupt.is_some_and(InterruptCondition::is_triggered) {
            return Err(SearchError::Cancelled);
        }
        self.with_interrupt(interrupt, |conn| {
            let state = read_cursor_snapshot(conn, session_id, conversation_id)?;
            Ok((state.revision.index_epoch, state.through, state.generation))
        })
    }

    /// Reports whether every non-empty segment in `scope` is covered by the current index epoch.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError`] if metadata or cursors cannot be read or are corrupt.
    pub fn is_lineage_covered(
        &self,
        session_id: &SessionId,
        scope: &ConversationHistoryScope,
    ) -> Result<LineageCoverage, SearchError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(|error| map_sqlite_error(&error, "begin lineage coverage snapshot"))?;
        let rev = read_revision(&tx)?;
        lineage_coverage_tx(&tx, session_id, scope, &rev.index_epoch, false)
    }

    /// Atomically applies a contiguous physical ingestion batch inside `BEGIN IMMEDIATE`.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError::Unavailable`] when opened read-only, [`SearchError::InvalidBatch`]
    /// on malformed batch bounds/documents, or storage errors.
    pub fn apply_batch<F>(
        &self,
        batch: &IndexBatch,
        live_session_check: F,
    ) -> Result<BatchApplyOutcome, SearchError>
    where
        F: FnOnce(&SessionId) -> bool,
    {
        self.apply_batch_with_interrupt(batch, live_session_check, None)
    }

    pub(crate) fn apply_batch_with_interrupt<F>(
        &self,
        batch: &IndexBatch,
        live_session_check: F,
        interrupt: Option<&InterruptCondition>,
    ) -> Result<BatchApplyOutcome, SearchError>
    where
        F: FnOnce(&SessionId) -> bool,
    {
        self.apply_batch_inner(
            batch.into(),
            Some(&batch.index_epoch),
            batch.expected_generation,
            live_session_check,
            interrupt,
        )
    }

    pub(super) fn apply_committed_batch(
        &self,
        batch: CommittedBatch<'_>,
        live_session_check: impl FnOnce(&SessionId) -> bool,
    ) -> Result<BatchApplyOutcome, SearchError> {
        // A rewind invalidates outstanding commit notifications. Only a fresh scan
        // can establish that its physical interval belongs to a later generation.
        self.apply_batch_inner(batch, None, 0, live_session_check, None)
    }

    fn apply_batch_inner<F>(
        &self,
        batch: CommittedBatch<'_>,
        expected_epoch: Option<&str>,
        expected_generation: u64,
        live_session_check: F,
        interrupt: Option<&InterruptCondition>,
    ) -> Result<BatchApplyOutcome, SearchError>
    where
        F: FnOnce(&SessionId) -> bool,
    {
        self.ensure_writable()?;
        validate_batch(batch)?;
        if interrupt.is_some_and(InterruptCondition::is_triggered) {
            return Err(SearchError::Cancelled);
        }

        self.with_interrupt(interrupt, |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| map_sqlite_error(&error, "begin apply_batch"))?;

            let CursorSnapshot {
                revision: current_revision,
                through: current_through,
                generation: current_generation,
                deleted,
                retired,
            } = read_cursor_snapshot(&tx, batch.session_id, batch.conversation_id)?;
            if expected_epoch.is_some_and(|epoch| epoch != current_revision.index_epoch) {
                return Ok(BatchApplyOutcome::StaleEpoch);
            }
            if deleted || !live_session_check(batch.session_id) {
                return Ok(BatchApplyOutcome::SessionDeleted);
            }
            if expected_generation != current_generation {
                return Ok(BatchApplyOutcome::StaleGeneration { current_generation });
            }
            if batch.examined_through <= current_through {
                return Ok(BatchApplyOutcome::AlreadyCovered { current_through });
            }
            if batch.after_entry_id > current_through {
                return Ok(BatchApplyOutcome::GapRejected { current_through });
            }

            if expected_epoch.is_none() && retired != Some(false) {
                if retired.is_some() || !batch.fresh_root || current_through != 0 {
                    return Ok(BatchApplyOutcome::GapRejected { current_through });
                }
                tx.execute(
                    "INSERT INTO conversation_lineage(session_id, conversation_id, retired)
                     VALUES (?1, ?2, 0)",
                    params![batch.session_id.as_str(), batch.conversation_id.as_str()],
                )
                .map_err(|error| map_sqlite_error(&error, "seed search root"))?;
            }
            let inserted_documents =
                insert_batch_documents(&tx, current_through, batch.documents)?;

            delete_excluded_tool_occurrences_across_session(
                &tx,
                batch.session_id,
                batch.excluded_tool_occurrences,
            )?;

            tx.execute(
                "INSERT INTO cursors (session_id, conversation_id, index_epoch, examined_through, generation)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(session_id, conversation_id) DO UPDATE SET
                     index_epoch = excluded.index_epoch,
                     examined_through = excluded.examined_through,
                     generation = excluded.generation",
                params![
                    batch.session_id.as_str(),
                    batch.conversation_id.as_str(),
                    current_revision.index_epoch,
                    to_i64(batch.examined_through, "batch examined_through")?,
                    to_i64(current_generation, "cursor generation")?,
                ],
            )
            .map_err(|error| map_sqlite_error(&error, "upsert cursor"))?;

            let new_revision = bump_revision(&tx, &current_revision)?;
            tx.commit()
                .map_err(|error| map_sqlite_error(&error, "commit apply_batch"))?;

            Ok(BatchApplyOutcome::Applied {
                examined_through: batch.examined_through,
                inserted_documents,
                revision: new_revision,
            })
        })
    }

    /// Trims documents beyond `new_through`, increments cursor generation, and bumps revision.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError::Unavailable`] when read-only, [`SearchError::InvalidBatch`] on
    /// generation overflow, or storage errors.
    pub fn rewind_conversation(
        &self,
        session_id: &SessionId,
        conversation_id: &ConversationId,
        expected_epoch: &str,
        expected_generation: u64,
        new_through: u64,
    ) -> Result<RewindOutcome, SearchError> {
        self.rewind_conversation_inner(
            session_id,
            conversation_id,
            expected_epoch,
            expected_generation,
            new_through,
            None,
        )
    }

    pub(crate) fn rewind_conversation_with_interrupt(
        &self,
        session_id: &SessionId,
        conversation_id: &ConversationId,
        expected_epoch: &str,
        expected_generation: u64,
        new_through: u64,
        interrupt: Option<&InterruptCondition>,
    ) -> Result<RewindOutcome, SearchError> {
        self.rewind_conversation_inner(
            session_id,
            conversation_id,
            expected_epoch,
            expected_generation,
            new_through,
            interrupt,
        )
    }

    fn rewind_conversation_inner(
        &self,
        session_id: &SessionId,
        conversation_id: &ConversationId,
        expected_epoch: &str,
        expected_generation: u64,
        new_through: u64,
        interrupt: Option<&InterruptCondition>,
    ) -> Result<RewindOutcome, SearchError> {
        self.ensure_writable()?;
        if interrupt.is_some_and(InterruptCondition::is_triggered) {
            return Err(SearchError::Cancelled);
        }

        self.with_interrupt(interrupt, |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| map_sqlite_error(&error, "begin rewind_conversation"))?;

            let CursorSnapshot {
                revision: current_revision,
                through: current_through,
                generation: current_generation,
                deleted,
                ..
            } = read_cursor_snapshot(&tx, session_id, conversation_id)?;
            if expected_epoch != current_revision.index_epoch {
                return Ok(RewindOutcome::StaleEpoch);
            }
            if deleted {
                return Ok(RewindOutcome::SessionDeleted);
            }
            if expected_generation != current_generation {
                return Ok(RewindOutcome::StaleGeneration { current_generation });
            }
            if new_through >= current_through {
                return Ok(RewindOutcome::NotAhead { current_through });
            }

            let removed_documents = tx
                .execute(
                    "DELETE FROM documents
                     WHERE session_id = ?1 AND source_conversation_id = ?2 AND entry_id > ?3",
                    params![
                        session_id.as_str(),
                        conversation_id.as_str(),
                        to_i64(new_through, "rewind new_through")?,
                    ],
                )
                .map_err(|error| map_sqlite_error(&error, "delete rewound documents"))?;

            let new_generation = current_generation.checked_add(1).ok_or_else(|| {
                SearchError::InvalidBatch("cursor generation overflow".to_owned())
            })?;
            tx.execute(
                "INSERT INTO cursors (session_id, conversation_id, index_epoch, examined_through, generation)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(session_id, conversation_id) DO UPDATE SET
                     index_epoch = excluded.index_epoch,
                     examined_through = excluded.examined_through,
                     generation = excluded.generation",
                params![
                    session_id.as_str(),
                    conversation_id.as_str(),
                    current_revision.index_epoch,
                    to_i64(new_through, "rewind new_through")?,
                    to_i64(new_generation, "rewind generation")?,
                ],
            )
            .map_err(|error| map_sqlite_error(&error, "update rewound cursor"))?;

            let new_revision = bump_revision(&tx, &current_revision)?;
            tx.commit()
                .map_err(|error| map_sqlite_error(&error, "commit rewind_conversation"))?;

            Ok(RewindOutcome::Rewound {
                examined_through: new_through,
                generation: new_generation,
                removed_documents,
                revision: new_revision,
            })
        })
    }

    /// Removes all indexed state for `session_id` and records a deletion tombstone.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError::Unavailable`] when read-only, or storage errors.
    pub fn purge_session(&self, session_id: &SessionId) -> Result<IndexRevision, SearchError> {
        self.ensure_writable()?;

        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| map_sqlite_error(&error, "begin purge_session"))?;

        let current_revision = read_revision(&tx)?;
        tx.execute(
            "DELETE FROM documents WHERE session_id = ?1",
            params![session_id.as_str()],
        )
        .map_err(|error| map_sqlite_error(&error, "purge session documents"))?;
        tx.execute(
            "DELETE FROM cursors WHERE session_id = ?1",
            params![session_id.as_str()],
        )
        .map_err(|error| map_sqlite_error(&error, "purge session cursors"))?;
        tx.execute(
            "DELETE FROM conversation_lineage WHERE session_id = ?1",
            params![session_id.as_str()],
        )
        .map_err(|error| map_sqlite_error(&error, "purge session lineage"))?;
        tx.execute(
            "INSERT OR IGNORE INTO deleted_sessions (session_id) VALUES (?1)",
            params![session_id.as_str()],
        )
        .map_err(|error| map_sqlite_error(&error, "tombstone deleted session"))?;

        let new_revision = bump_revision(&tx, &current_revision)?;
        tx.commit()
            .map_err(|error| map_sqlite_error(&error, "commit purge_session"))?;

        Ok(new_revision)
    }

    /// Mirrors physical conversation lineage edges inside the search index without touching session stores.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError::Unavailable`] when read-only, or storage errors.
    pub fn upsert_conversation_lineages(
        &self,
        session_id: &SessionId,
        edges: &[LineageEdge],
    ) -> Result<IndexRevision, SearchError> {
        self.upsert_conversation_lineages_if_live(session_id, edges, |_| true)
    }

    pub(crate) fn upsert_conversation_lineages_if_live<F>(
        &self,
        session_id: &SessionId,
        edges: &[LineageEdge],
        live_session_check: F,
    ) -> Result<IndexRevision, SearchError>
    where
        F: FnOnce(&SessionId) -> bool,
    {
        self.upsert_conversation_lineages_inner(session_id, edges, live_session_check, None)
    }

    pub(crate) fn upsert_conversation_lineages_with_interrupt<F>(
        &self,
        session_id: &SessionId,
        edges: &[LineageEdge],
        live_session_check: F,
        interrupt: Option<&InterruptCondition>,
    ) -> Result<IndexRevision, SearchError>
    where
        F: FnOnce(&SessionId) -> bool,
    {
        self.upsert_conversation_lineages_inner(session_id, edges, live_session_check, interrupt)
    }

    fn upsert_conversation_lineages_inner<F>(
        &self,
        session_id: &SessionId,
        edges: &[LineageEdge],
        live_session_check: F,
        interrupt: Option<&InterruptCondition>,
    ) -> Result<IndexRevision, SearchError>
    where
        F: FnOnce(&SessionId) -> bool,
    {
        self.ensure_writable()?;
        if interrupt.is_some_and(InterruptCondition::is_triggered) {
            return Err(SearchError::Cancelled);
        }

        self.with_interrupt(interrupt, |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| map_sqlite_error(&error, "begin upsert_conversation_lineages"))?;

            let current_revision = read_revision(&tx)?;
            if edges.is_empty()
                || is_session_deleted(&tx, session_id)?
                || !live_session_check(session_id)
            {
                return Ok(current_revision);
            }

            let existing = {
                let mut query = tx
                    .prepare_cached(
                        "SELECT conversation_id, parent_conversation_id, parent_through_entry, retired
                         FROM conversation_lineage
                         WHERE session_id = ?1",
                    )
                    .map_err(|error| map_sqlite_error(&error, "prepare lineage read"))?;
                let rows = query
                    .query_map(params![session_id.as_str()], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, Option<i64>>(2)?,
                            row.get::<_, i64>(3)?,
                        ))
                    })
                    .map_err(|error| map_sqlite_error(&error, "query existing lineage"))?;
                let mut map = BTreeMap::new();
                for row in rows {
                    let (conversation_key, parent, through, retired) =
                        row.map_err(|error| map_sqlite_error(&error, "read existing lineage"))?;
                    map.insert(conversation_key, (parent, through, retired));
                }
                map
            };

            let mut stmt = tx
                .prepare_cached(
                    "INSERT INTO conversation_lineage (
                        session_id, conversation_id, parent_conversation_id, parent_through_entry, retired
                    ) VALUES (?1, ?2, ?3, ?4, ?5)
                    ON CONFLICT(session_id, conversation_id) DO UPDATE SET
                        parent_conversation_id = excluded.parent_conversation_id,
                        parent_through_entry = excluded.parent_through_entry,
                        retired = excluded.retired",
                )
                .map_err(|error| map_sqlite_error(&error, "prepare lineage upsert"))?;

            let mut changed = false;
            for edge in edges {
                let parent_str = edge
                    .parent_conversation_id
                    .as_ref()
                    .map(ConversationId::as_str);
                let parent_through = edge
                    .parent_through_entry
                    .map(|value| to_i64(value, "lineage parent_through_entry"))
                    .transpose()?;
                let retired_int = i64::from(edge.retired);
                let matches_existing = existing.get(edge.conversation_id.as_str()).is_some_and(
                    |(old_parent, old_through, old_retired)| {
                        old_parent.as_deref() == parent_str
                            && *old_through == parent_through
                            && *old_retired == retired_int
                    },
                );
                if matches_existing {
                    continue;
                }
                stmt.execute(params![
                    session_id.as_str(),
                    edge.conversation_id.as_str(),
                    parent_str,
                    parent_through,
                    retired_int,
                ])
                .map_err(|error| map_sqlite_error(&error, "upsert lineage edge"))?;
                changed = true;
            }
            drop(stmt);

            if !changed {
                return Ok(current_revision);
            }
            let new_revision = bump_revision(&tx, &current_revision)?;
            tx.commit()
                .map_err(|error| map_sqlite_error(&error, "commit upsert_conversation_lineages"))?;

            Ok(new_revision)
        })
    }

    /// Resolves how `(source_conversation_id, source_entry_id)` relates to the caller's active node
    /// using only the mirrored `conversation_lineage` table.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError`] on storage failures or corrupt lineage cutoffs.
    pub fn resolve_source_lineage<F>(
        &self,
        session_id: &SessionId,
        active_node_id: &SessionNodeId,
        active_conversation_id: &ConversationId,
        source_conversation_id: &ConversationId,
        source_entry_id: u64,
        conversation_to_node: F,
    ) -> Result<LineageVisibility, SearchError>
    where
        F: Fn(&ConversationId) -> Option<SessionNodeId>,
    {
        if source_conversation_id == active_conversation_id {
            return Ok(LineageVisibility::ActiveLocal {
                node_id: active_node_id.clone(),
                conversation_id: active_conversation_id.clone(),
            });
        }

        let conn = self.lock_conn()?;
        let cutoff: Option<i64> = conn
            .query_row(
                "WITH RECURSIVE chain(conv_id, through) AS (
                    SELECT l.parent_conversation_id, l.parent_through_entry
                    FROM conversation_lineage l
                    WHERE l.session_id = ?1
                      AND l.conversation_id = ?2
                      AND l.parent_conversation_id IS NOT NULL
                      AND l.parent_through_entry IS NOT NULL
                    UNION
                    SELECT l.parent_conversation_id, min(chain.through, l.parent_through_entry)
                    FROM chain
                    JOIN conversation_lineage l
                      ON l.session_id = ?1 AND l.conversation_id = chain.conv_id
                    WHERE l.parent_conversation_id IS NOT NULL
                      AND l.parent_through_entry IS NOT NULL
                )
                SELECT through FROM chain WHERE conv_id = ?3 LIMIT 1",
                params![
                    session_id.as_str(),
                    active_conversation_id.as_str(),
                    source_conversation_id.as_str(),
                ],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| map_sqlite_error(&error, "resolve source lineage"))?;

        if let Some(raw_cutoff) = cutoff {
            let cutoff_entry = to_u64(raw_cutoff, "lineage cutoff_entry")?;
            if cutoff_entry > 0 && source_entry_id <= cutoff_entry {
                return Ok(LineageVisibility::ActiveInherited {
                    active_node_id: active_node_id.clone(),
                    active_conversation_id: active_conversation_id.clone(),
                    source_conversation_id: source_conversation_id.clone(),
                    cutoff_entry,
                });
            }
        }

        Ok(LineageVisibility::InactiveBranch {
            source_node_id: conversation_to_node(source_conversation_id),
            source_conversation_id: source_conversation_id.clone(),
        })
    }

    /// Executes a scoped, read-only, deduplicated search query at one consistent snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError::QueryTooLarge`], [`SearchError::InvalidQuery`],
    /// [`SearchError::StaleRevision`], or storage errors.
    pub fn search(&self, req: &SearchQueryRequest) -> Result<SearchPage, SearchError> {
        self.search_inner(req, None)
    }

    /// Executes a scoped, read-only search query with cancellation during SQLite execution.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError::Cancelled`] if `cancel` fires before or during query execution,
    /// plus the same validation, revision, and storage errors as [`Self::search`].
    pub fn search_with_cancel(
        &self,
        req: &SearchQueryRequest,
        cancel: &CancellationToken,
    ) -> Result<SearchPage, SearchError> {
        let interrupt = InterruptCondition::from_cancel_and_deadline(Some(cancel), None, None);
        self.search_inner(req, interrupt.as_ref())
    }

    fn search_inner(
        &self,
        req: &SearchQueryRequest,
        interrupt: Option<&InterruptCondition>,
    ) -> Result<SearchPage, SearchError> {
        let limit_i64 = query_bound_to_i64(req.limit, "limit")?;
        let offset_i64 = query_bound_to_i64(req.offset, "offset")?;
        let half_life_ms = validate_half_life_ms(req.ranking)?;
        if interrupt.is_some_and(InterruptCondition::is_triggered) {
            return Err(SearchError::Cancelled);
        }

        self.with_interrupt(interrupt, |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(|error| map_sqlite_error(&error, "begin search snapshot"))?;

            let revision = read_revision(&tx)?;
            if let Some(expected) = &req.expected_revision
                && *expected != revision
            {
                return Err(SearchError::StaleRevision {
                    expected: expected.clone(),
                    actual: revision,
                });
            }

            let incomplete = match &req.scope {
                SearchScope::Conversation(scope) => {
                    !lineage_coverage_tx(
                        &tx,
                        &scope.session_id,
                        &scope.history,
                        &revision.index_epoch,
                        false,
                    )?
                    .covered
                }
                SearchScope::Sessions(_) => false,
            };
            let Some(compiled) = compile_query(&req.query)? else {
                return Ok(empty_page(revision, incomplete));
            };
            let Some(scope_sql) = build_scope_sql(&req.scope)? else {
                return Ok(empty_page(revision, incomplete));
            };

            let Some(selection) =
                resolve_active_query(&tx, req, &compiled, &scope_sql, incomplete, interrupt)?
            else {
                return Ok(empty_page(revision, incomplete));
            };
            let hits = if selection.total_unique_messages > 0
                && req.limit > 0
                && (req.offset as u64) < selection.total_unique_messages
            {
                if let Some(cond) = interrupt {
                    cond.check()?;
                }
                let effective_half_life = match selection.ranking {
                    RankingMode::StrictBm25 => None,
                    RankingMode::RecencyWeightedBm25 { .. } => half_life_ms,
                };
                fetch_page_hits(
                    &tx,
                    selection.query,
                    &scope_sql,
                    selection.ranking,
                    effective_half_life,
                    offset_i64,
                    limit_i64,
                )?
            } else {
                Vec::new()
            };

            let has_more = (req.offset as u64).saturating_add(hits.len() as u64)
                < selection.total_unique_messages;

            Ok(SearchPage {
                incomplete,
                revision,
                total_unique_messages: selection.total_unique_messages,
                by_month: selection.by_month,
                relaxed_applied: selection.relaxed_applied,
                hits,
                has_more,
            })
        })
    }

    /// Runs strictly read-only rare-term DF and candidate lookups inside `scope`.
    ///
    /// Returns [`PrecheckTermMatch::TooFrequent`] for any term matching more than
    /// `rare_max_messages` distinct messages, and honors `cancel` and `deadline` via
    /// the SQLite progress handler.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError::Cancelled`], [`SearchError::QueryTooLarge`], or storage errors.
    pub fn precheck_terms(
        &self,
        scope: &ConversationSearchScope,
        terms: &[String],
        rare_max_messages: usize,
        cancel: &CancellationToken,
        deadline: Option<Instant>,
    ) -> Result<PrecheckTermLookup, SearchError> {
        let interrupt = InterruptCondition::from_cancel_and_deadline(Some(cancel), None, deadline);
        if interrupt
            .as_ref()
            .is_some_and(InterruptCondition::is_triggered)
        {
            return Err(SearchError::Cancelled);
        }
        let fetch_limit_i64 =
            query_bound_to_i64(rare_max_messages.saturating_add(1), "rare_max_messages")?;

        self.with_interrupt(interrupt.as_ref(), |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(|error| map_sqlite_error(&error, "begin precheck snapshot"))?;

            let revision = read_revision(&tx)?;
            let coverage = lineage_coverage_tx(
                &tx,
                &scope.session_id,
                &scope.history,
                &revision.index_epoch,
                scope.retirement_filter == RetirementFilter::RetiredOnly,
            )?;
            if !coverage.covered || !coverage.any_indexed {
                let empty_terms = terms
                    .iter()
                    .map(|term| {
                        (
                            term.clone(),
                            PrecheckTermMatch::Matches {
                                message_count: 0,
                                candidates: Vec::new(),
                            },
                        )
                    })
                    .collect();
                return Ok(PrecheckTermLookup {
                    revision,
                    any_indexed: false,
                    terms: empty_terms,
                });
            }

            let scope_sql = build_conversation_scope_sql(scope)?;
            let results = if let Some(ref scope_clause) = scope_sql {
                run_precheck_queries(
                    &tx,
                    scope_clause,
                    terms,
                    rare_max_messages,
                    fetch_limit_i64,
                    interrupt.as_ref(),
                )?
            } else {
                empty_precheck_terms(terms)
            };

            Ok(PrecheckTermLookup {
                revision,
                any_indexed: true,
                terms: results,
            })
        })
    }

    /// Counts distinct eligible messages matching each single term within `scope`.
    ///
    /// # Errors
    ///
    /// Returns [`SearchError::QueryTooLarge`] or storage errors.
    pub fn count_term_message_frequencies(
        &self,
        scope: &ConversationSearchScope,
        terms: &[String],
    ) -> Result<TermFrequencyReport, SearchError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(|error| map_sqlite_error(&error, "begin term frequency snapshot"))?;

        let revision = read_revision(&tx)?;
        let scope_sql = build_conversation_scope_sql(scope)?;
        let mut counts = BTreeMap::new();

        for term in terms {
            let Some(phrase) = compile_single_term(term)? else {
                counts.insert(term.clone(), 0);
                continue;
            };
            let Some(ref scope_clause) = scope_sql else {
                counts.insert(term.clone(), 0);
                continue;
            };
            let count = match plan_match(&tx, scope_clause, &phrase)? {
                Some(query) => count_distinct_messages(&tx, query, scope_clause)?,
                None => 0,
            };
            counts.insert(term.clone(), count);
        }

        Ok(TermFrequencyReport { revision, counts })
    }

    fn with_interrupt<T>(
        &self,
        interrupt: Option<&InterruptCondition>,
        f: impl FnOnce(&mut Connection) -> Result<T, SearchError>,
    ) -> Result<T, SearchError> {
        let mut conn = self.lock_conn()?;
        let Some(condition) = interrupt else {
            return f(&mut conn);
        };
        condition.check()?;
        let signal = condition.clone();
        conn.progress_handler(INTERRUPT_STEPS, Some(move || signal.is_triggered()))
            .map_err(|error| map_sqlite_error(&error, "install search interrupt"))?;
        let normal = if self.read_only {
            READ_BUSY_TIMEOUT
        } else {
            DEFAULT_BUSY_TIMEOUT
        };
        let timeout = condition.busy_timeout();
        let guard = SqlInterruptGuard {
            conn: &mut conn,
            restore_busy_timeout: (timeout < normal).then_some(normal),
        };
        if guard.restore_busy_timeout.is_some() {
            guard
                .conn
                .busy_timeout(timeout)
                .map_err(|error| map_sqlite_error(&error, "bound search lock wait"))?;
        }
        let result = f(guard.conn);
        if matches!(result, Err(SearchError::TransientStorage(_))) {
            condition.check()?;
        }
        result
    }

    pub(super) fn discard_replaced(slot: &mut Option<Self>, path: &Path) -> bool {
        if slot
            .as_ref()
            .is_some_and(|store| FileIdentity::stat(path) != Some(store.file_id))
        {
            *slot = None;
            return true;
        }
        false
    }

    fn checked(self) -> Result<Self, SearchError> {
        let check: String = self
            .lock_conn()?
            .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))
            .map_err(|error| map_sqlite_error(&error, "quick_check search index"))?;
        if check != "ok" {
            return Err(SearchError::IndexCorrupt(format!(
                "quick_check failed: {check}"
            )));
        }
        Ok(self)
    }

    fn ensure_writable(&self) -> Result<(), SearchError> {
        if self.read_only {
            return Err(SearchError::Unavailable(
                "search index opened read-only".to_owned(),
            ));
        }
        Ok(())
    }

    pub(super) fn lock_conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>, SearchError> {
        self.connection
            .lock()
            .map_err(|_| SearchError::Unavailable("search index lock poisoned".to_owned()))
    }
}

#[derive(Clone)]
pub(crate) struct InterruptCondition {
    cancel: Option<CancellationToken>,
    secondary_cancel: Option<CancellationToken>,
    deadline: Option<Instant>,
}

impl InterruptCondition {
    pub(crate) fn from_cancel_and_deadline(
        cancel: Option<&CancellationToken>,
        secondary_cancel: Option<&CancellationToken>,
        deadline: Option<Instant>,
    ) -> Option<Self> {
        if cancel.is_none() && secondary_cancel.is_none() && deadline.is_none() {
            return None;
        }
        Some(Self {
            cancel: cancel.cloned(),
            secondary_cancel: secondary_cancel.cloned(),
            deadline,
        })
    }

    fn is_triggered(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
            || self
                .secondary_cancel
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
            || self.deadline.is_some_and(|d| Instant::now() >= d)
    }

    pub(super) const fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub(super) fn busy_timeout(&self) -> Duration {
        busy_timeout(self.deadline)
    }

    pub(super) fn check(&self) -> Result<(), SearchError> {
        if self.is_triggered() {
            Err(SearchError::Cancelled)
        } else {
            Ok(())
        }
    }
}

fn busy_timeout(deadline: Option<Instant>) -> Duration {
    deadline.map_or(DEFAULT_BUSY_TIMEOUT, |until| {
        until
            .saturating_duration_since(Instant::now())
            .saturating_add(Duration::from_millis(1))
            .min(DEFAULT_BUSY_TIMEOUT)
    })
}

struct SqlInterruptGuard<'a> {
    conn: &'a mut Connection,
    restore_busy_timeout: Option<Duration>,
}

impl Drop for SqlInterruptGuard<'_> {
    fn drop(&mut self) {
        let _ = self.conn.progress_handler(0, None::<fn() -> bool>);
        if let Some(timeout) = self.restore_busy_timeout {
            let _ = self.conn.busy_timeout(timeout);
        }
    }
}

fn lineage_coverage_tx(
    conn: &Connection,
    session_id: &SessionId,
    scope: &ConversationHistoryScope,
    current_epoch: &str,
    retired_only: bool,
) -> Result<LineageCoverage, SearchError> {
    if is_session_deleted(conn, session_id)? {
        return Ok(LineageCoverage {
            covered: false,
            any_indexed: false,
        });
    }
    let active_segments: Vec<&LineageSegment> = scope
        .segments
        .iter()
        .filter(|seg| seg.entry_through > 0)
        .collect();
    if active_segments.is_empty() {
        return Ok(LineageCoverage {
            covered: true,
            any_indexed: false,
        });
    }
    let mut stmt = conn
        .prepare_cached(
            "SELECT index_epoch, examined_through
             FROM cursors
             WHERE session_id = ?1 AND conversation_id = ?2",
        )
        .map_err(|error| map_sqlite_error(&error, "prepare lineage coverage read"))?;
    let mut covered = true;
    let mut any_indexed = false;
    for seg in active_segments {
        let required_end = match &scope.retirement {
            CompactionRetirement::Compacted {
                retired_entry_ends, ..
            } if retired_only => {
                let Some(end) = retired_entry_ends.get(&seg.conversation_id) else {
                    continue;
                };
                (*end).min(seg.entry_through)
            }
            _ => seg.entry_through,
        };
        let row = stmt
            .query_row(
                params![session_id.as_str(), seg.conversation_id.as_str()],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()
            .map_err(|error| map_sqlite_error(&error, "query lineage coverage cursor"))?;
        match row {
            Some((epoch, examined_through)) if epoch == current_epoch => {
                let examined_through = to_u64(examined_through, "cursor examined_through")?;
                if examined_through > 0 {
                    any_indexed = true;
                }
                if examined_through < required_end {
                    covered = false;
                }
            }
            _ => {
                covered = false;
            }
        }
    }
    Ok(LineageCoverage {
        covered,
        any_indexed,
    })
}

struct ActiveQuerySelection<'a> {
    query: PlannedMatch<'a>,
    ranking: RankingMode,
    relaxed_applied: bool,
    total_unique_messages: u64,
    by_month: BTreeMap<String, u64>,
}

fn validate_half_life_ms(ranking: RankingMode) -> Result<Option<f64>, SearchError> {
    match ranking {
        RankingMode::StrictBm25 => Ok(None),
        RankingMode::RecencyWeightedBm25 { half_life_days, .. } => {
            let ms = half_life_days * MILLIS_PER_DAY;
            if !half_life_days.is_finite() || half_life_days <= 0.0 || !ms.is_finite() || ms <= 0.0
            {
                return Err(SearchError::InvalidQuery(
                    "half_life_days must be finite and positive".to_owned(),
                ));
            }
            Ok(Some(ms))
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DocumentScan {
    Ordinal,
    Timestamp,
    Postings,
}

#[derive(Clone, Copy)]
struct PlannedMatch<'a> {
    expression: &'a str,
    documents: DocumentScan,
}

impl PlannedMatch<'_> {
    fn for_ranked_page(mut self, total: u64) -> Self {
        const RANK_ONCE_FROM: u64 = 6;
        if total >= RANK_ONCE_FROM {
            self.documents = DocumentScan::Postings;
        }
        self
    }
}

fn ordinal_limit(scope: &ConversationSearchScope) -> Result<i64, SearchError> {
    let mut end = to_i64(scope.history.readable_end_ordinal, "readable_end_ordinal")?;
    if let Some(before) = scope.before_ordinal {
        end = end.min(to_i64(before, "before_ordinal")? - 1);
    }
    Ok(end)
}

fn filtered_document_bound(
    tx: &Connection,
    scope: &ScopeSql<'_>,
    documents: DocumentScan,
    bound: i64,
) -> Result<i64, SearchError> {
    let mut params = scope.params.clone();
    let limit = push_param(&mut params, Value::Integer(bound));
    let sql = format!(
        "WITH {} SELECT count(*) FROM (
            SELECT 1 FROM {} WHERE 1 {} LIMIT {limit}
        )",
        scope.cte_prefix,
        scope.document_source(documents),
        scope.where_sql
    );
    tx.query_row(&sql, params_from_iter(params), |row| row.get(0))
        .map_err(|error| map_sqlite_error(&error, "probe ranked document filters"))
}

fn plan_match<'a>(
    tx: &Connection,
    filters: &ScopeSql<'_>,
    expression: &'a str,
) -> Result<Option<PlannedMatch<'a>>, SearchError> {
    const MATCHES_PER_ORDINAL: i64 = 64;
    const PROBE_GROWTH: i64 = 8;
    let mut plan = PlannedMatch {
        expression,
        documents: DocumentScan::Ordinal,
    };
    let Some((scope, mut bound)) = filters.conversation else {
        return Ok(Some(plan));
    };
    let postings_exceed = |limit: i64| {
        tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM documents_fts
             WHERE documents_fts MATCH ?1 LIMIT 1 OFFSET ?2)",
            params![expression, limit],
            |row| row.get::<_, bool>(0),
        )
        .map_err(|error| map_sqlite_error(&error, "probe ranked match volume"))
    };
    let timed = scope.since_ms.is_some() || scope.until_ms.is_some();
    let prefix = expression.contains('*');
    if timed || prefix || scope.roles.is_some() || !scope.include_tools {
        let mut limit = if timed {
            bound.min(MATCHES_PER_ORDINAL)
        } else {
            bound
        };
        loop {
            if !prefix && !postings_exceed(limit / PROBE_GROWTH)? {
                plan.documents = DocumentScan::Postings;
                return Ok(Some(plan));
            }
            if limit == bound {
                break;
            }
            let more: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM documents INDEXED BY documents_session_time_idx
                     WHERE session_id = ?1 AND committed_at_ms BETWEEN ?2 AND ?3 LIMIT 1 OFFSET ?4)",
                    params![
                        scope.session_id.as_str(),
                        scope.since_ms.unwrap_or(i64::MIN),
                        scope.until_ms.unwrap_or(i64::MAX),
                        limit
                    ],
                    |row| row.get(0),
                )
                .map_err(|error| map_sqlite_error(&error, "probe ranked time window"))?;
            if !more {
                plan.documents = DocumentScan::Timestamp;
                break;
            }
            limit = bound.min(limit.saturating_mul(PROBE_GROWTH));
        }
        let cap = if prefix { 2 } else { limit.max(1) };
        bound = filtered_document_bound(tx, filters, plan.documents, cap)?;
        if bound == 0 {
            return Ok(None);
        }
    }
    if bound > 1 && (prefix || !postings_exceed(bound.saturating_mul(MATCHES_PER_ORDINAL))?) {
        plan.documents = DocumentScan::Postings;
    }
    Ok(Some(plan))
}

fn resolve_active_query<'a>(
    tx: &Connection,
    req: &SearchQueryRequest,
    compiled: &'a super::query::CompiledQuery,
    scope: &ScopeSql<'_>,
    incomplete: bool,
    interrupt: Option<&InterruptCondition>,
) -> Result<Option<ActiveQuerySelection<'a>>, SearchError> {
    let select = |expression: &'a str, ranking, relaxed: bool| -> Result<_, SearchError> {
        if let Some(cond) = interrupt {
            cond.check()?;
        }
        let Some(query) = plan_match(tx, scope, expression)? else {
            return Ok(None);
        };
        let (total, by_month) = if req.include_month_buckets {
            let months = bucket_by_month(tx, query, scope)?;
            (months.values().sum(), months)
        } else {
            (count_distinct_messages(tx, query, scope)?, BTreeMap::new())
        };
        let query = if scope.conversation.is_some() {
            query.for_ranked_page(total)
        } else {
            query
        };
        Ok(Some(ActiveQuerySelection {
            query,
            ranking,
            relaxed_applied: relaxed && total > 0,
            total_unique_messages: total,
            by_month,
        }))
    };
    let relaxed = compiled.relaxed_match.as_deref().filter(|_| !incomplete);
    if req.policy == QueryPolicy::RelaxedOnly {
        return select(
            relaxed.unwrap_or(&compiled.strict_match),
            RankingMode::StrictBm25,
            relaxed.is_some(),
        );
    }
    let strict = select(&compiled.strict_match, req.ranking, false)?;
    if strict
        .as_ref()
        .is_some_and(|selection| selection.total_unique_messages == 0)
        && req.offset == 0
        && req.policy == QueryPolicy::Relaxed
        && let Some(expression) = relaxed
    {
        return select(expression, RankingMode::StrictBm25, true);
    }
    Ok(strict)
}

struct ScopeSql<'a> {
    conversation: Option<(&'a ConversationSearchScope, i64)>,
    cte_prefix: String,
    join_sql: String,
    active_ranges: Option<String>,
    where_sql: String,
    params: Vec<Value>,
}

impl ScopeSql<'_> {
    fn document_source(&self, scan: DocumentScan) -> String {
        if scan == DocumentScan::Ordinal
            && let Some(ranges) = &self.active_ranges
        {
            return format!(
                "seg CROSS JOIN ({ranges}) span CROSS JOIN documents d
                 ON d.source_conversation_id = seg.conv_id AND d.message_ordinal BETWEEN span.lo AND span.hi"
            );
        }
        if scan == DocumentScan::Timestamp {
            "seg JOIN documents d INDEXED BY documents_session_time_idx
             ON d.source_conversation_id = seg.conv_id"
                .to_owned()
        } else {
            "seg CROSS JOIN documents d INDEXED BY documents_session_ordinal_idx
             ON d.source_conversation_id = seg.conv_id"
                .to_owned()
        }
    }

    fn match_source(&self, scan: DocumentScan) -> String {
        if scan == DocumentScan::Postings {
            return format!(
                "documents_fts CROSS JOIN documents d ON d.rowid = documents_fts.rowid {}",
                self.join_sql
            );
        }
        if self.conversation.is_none() {
            return "documents_fts JOIN documents d ON d.rowid = documents_fts.rowid".to_owned();
        }
        format!(
            "{} JOIN documents_fts ON d.rowid = documents_fts.rowid",
            self.document_source(scan)
        )
    }
}

fn empty_page(revision: IndexRevision, incomplete: bool) -> SearchPage {
    SearchPage {
        incomplete,
        revision,
        total_unique_messages: 0,
        by_month: BTreeMap::new(),
        relaxed_applied: false,
        hits: Vec::new(),
        has_more: false,
    }
}

fn build_scope_sql(scope: &SearchScope) -> Result<Option<ScopeSql<'_>>, SearchError> {
    match scope {
        SearchScope::Conversation(conv) => build_conversation_scope_sql(conv),
        SearchScope::Sessions(sessions) => build_sessions_scope_sql(sessions),
    }
}

fn build_conversation_scope_sql(
    scope: &ConversationSearchScope,
) -> Result<Option<ScopeSql<'_>>, SearchError> {
    let active_segments: Vec<&LineageSegment> = scope
        .history
        .segments
        .iter()
        .filter(|seg| seg.entry_through > 0)
        .collect();
    if scope.history.readable_end_ordinal == 0 || active_segments.is_empty() {
        return Ok(None);
    }
    if scope.before_ordinal == Some(0) {
        return Ok(None);
    }
    if scope.roles.as_ref().is_some_and(Vec::is_empty) {
        return Ok(None);
    }
    if let (Some(since), Some(until)) = (scope.since_ms, scope.until_ms)
        && since > until
    {
        return Ok(None);
    }

    if is_empty_retirement_filter(scope.retirement_filter, &scope.history.retirement) {
        return Ok(None);
    }

    let mut params = Vec::new();
    let mut values_sql = String::new();
    for (idx, seg) in active_segments.iter().enumerate() {
        if idx > 0 {
            values_sql.push_str(", ");
        }
        let conv_p = push_param(
            &mut params,
            Value::Text(seg.conversation_id.as_str().to_owned()),
        );
        let through_p = push_param(
            &mut params,
            Value::Integer(to_i64(seg.entry_through, "segment entry_through")?),
        );
        let _ = write!(values_sql, "({conv_p}, {through_p})");
    }
    let cte_prefix = format!("seg(conv_id, entry_through) AS (VALUES {values_sql})");
    let join_sql = "JOIN seg ON seg.conv_id = d.source_conversation_id".to_owned();

    let session_p = push_param(
        &mut params,
        Value::Text(scope.session_id.as_str().to_owned()),
    );
    let mut where_sql =
        format!("AND d.session_id = {session_p} AND d.entry_id <= seg.entry_through");
    let (ordinals, active_ranges) = append_ordinal_filter(&mut where_sql, &mut params, scope)?;
    append_common_filters(
        &mut where_sql,
        &mut params,
        scope.include_tools,
        scope.roles.as_deref(),
        scope.since_ms,
        scope.until_ms,
    );

    if !scope.exclude_message_ids.is_empty() {
        let excluded: Vec<&str> = scope
            .exclude_message_ids
            .iter()
            .map(MessageId::as_str)
            .collect();
        let json = serde_json::to_string(&excluded).map_err(|error| {
            SearchError::InvalidQuery(format!("serialize exclude_message_ids: {error}"))
        })?;
        let p = push_param(&mut params, Value::Text(json));
        let _ = write!(
            where_sql,
            " AND d.message_id NOT IN (SELECT value FROM json_each({p}))"
        );
    }

    Ok(Some(ScopeSql {
        conversation: Some((scope, ordinals)),
        cte_prefix,
        join_sql,
        active_ranges,
        where_sql,
        params,
    }))
}

fn build_sessions_scope_sql(
    scope: &CrossSessionSearchScope,
) -> Result<Option<ScopeSql<'_>>, SearchError> {
    if scope.authorized_sessions.is_empty() {
        return Ok(None);
    }
    if scope.roles.as_ref().is_some_and(Vec::is_empty) {
        return Ok(None);
    }
    if let (Some(since), Some(until)) = (scope.since_ms, scope.until_ms)
        && since > until
    {
        return Ok(None);
    }

    let mut params = Vec::new();
    let sessions: Vec<&str> = scope
        .authorized_sessions
        .iter()
        .map(SessionId::as_str)
        .collect();
    let json = serde_json::to_string(&sessions).map_err(|error| {
        SearchError::InvalidQuery(format!("serialize authorized_sessions: {error}"))
    })?;
    let p = push_param(&mut params, Value::Text(json));
    let mut where_sql = format!("AND d.session_id IN (SELECT value FROM json_each({p}))");
    if let Some(sources) = &scope.navigable_sources {
        let json = serde_json::to_string(sources)
            .map_err(|error| SearchError::InvalidQuery(error.to_string()))?;
        let p = push_param(&mut params, Value::Text(json));
        let _ = write!(
            where_sql,
            " AND (d.session_id, d.source_conversation_id) IN (
            SELECT json_extract(value, '$[0]'), json_extract(value, '$[1]') FROM json_each({p})
        )"
        );
    }

    append_common_filters(
        &mut where_sql,
        &mut params,
        scope.include_tools,
        scope.roles.as_deref(),
        scope.since_ms,
        scope.until_ms,
    );

    Ok(Some(ScopeSql {
        conversation: None,
        cte_prefix: String::new(),
        join_sql: String::new(),
        active_ranges: None,
        where_sql,
        params,
    }))
}

const fn is_empty_retirement_filter(
    filter: RetirementFilter,
    retirement: &CompactionRetirement,
) -> bool {
    matches!(
        (filter, retirement),
        (
            RetirementFilter::RetiredOnly,
            CompactionRetirement::NoCompaction
                | CompactionRetirement::Compacted {
                    retired_partition: RetiredPartition::Empty
                        | RetiredPartition::ContinuousPrefix {
                            retired_before_ordinal: 0..=1,
                        },
                    ..
                }
        )
    )
}

fn append_ordinal_filter(
    where_sql: &mut String,
    params: &mut Vec<Value>,
    scope: &ConversationSearchScope,
) -> Result<(i64, Option<String>), SearchError> {
    let mut active_bounds = None;
    let partition = match &scope.history.retirement {
        CompactionRetirement::NoCompaction => &RetiredPartition::Empty,
        CompactionRetirement::Compacted {
            retired_partition, ..
        } => retired_partition,
    };
    let mut end = ordinal_limit(scope)?;
    let ordinals = match (scope.retirement_filter, partition) {
        (RetirementFilter::AllVisible, _) | (_, RetiredPartition::Empty) => end,
        (
            filter,
            RetiredPartition::ContinuousPrefix {
                retired_before_ordinal,
            },
        ) => {
            let before = to_i64(*retired_before_ordinal, "retired_before_ordinal")?;
            let retired = end.min((before - 1).max(0));
            if filter == RetirementFilter::RetiredOnly {
                end = retired;
                retired
            } else {
                let lower = push_param(params, Value::Integer(before));
                let _ = write!(where_sql, " AND d.message_ordinal >= {lower}");
                end - retired
            }
        }
        (
            filter,
            RetiredPartition::NonContiguous {
                base_frontier,
                active_through_base,
            },
        ) => {
            let base = to_i64(*base_frontier, "base_frontier")?;
            let through = end.min(base);
            let active = if through == base {
                active_through_base.len()
            } else {
                active_through_base
                    .range(..=to_u64(through, "retirement bound")?)
                    .count()
            };
            let retired = (through - query_bound_to_i64(active, "active originals")?).max(0);
            let active_json = serde_json::to_string(active_through_base).map_err(|error| {
                SearchError::InvalidQuery(format!("serialize active_through_base: {error}"))
            })?;
            let active_p = push_param(params, Value::Text(active_json));
            if filter == RetirementFilter::RetiredOnly {
                end = through;
                let _ = write!(
                    where_sql,
                    " AND d.message_ordinal NOT IN (SELECT value FROM json_each({active_p}))"
                );
                retired
            } else {
                let base_p = push_param(params, Value::Integer(through));
                let _ = write!(
                    where_sql,
                    " AND (d.message_ordinal > {base_p} OR d.message_ordinal IN (SELECT value FROM json_each({active_p})))"
                );
                let seeks = active.saturating_mul(scope.history.segments.len());
                if query_bound_to_i64(seeks, "retained message seeks")? < retired {
                    active_bounds = Some((active_p, base_p));
                }
                end - retired
            }
        }
    };
    let upper = push_param(params, Value::Integer(end));
    let _ = write!(where_sql, " AND d.message_ordinal <= {upper}");
    let active_ranges = active_bounds.map(|(active, base)| {
        format!(
            "SELECT value AS lo, value AS hi FROM json_each({active}) WHERE value <= {base}
             UNION ALL SELECT {base}+1, {upper} WHERE {base} < {upper}"
        )
    });
    Ok((ordinals, active_ranges))
}

fn append_common_filters(
    where_sql: &mut String,
    params: &mut Vec<Value>,
    include_tools: bool,
    roles: Option<&[SearchMessageRole]>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
) {
    if !include_tools {
        where_sql
            .push_str(" AND d.role != 'tool' AND d.part_kind NOT IN ('tool_call', 'tool_result')");
    }
    if let Some(roles) = roles {
        let placeholders = roles
            .iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|role| push_param(params, Value::Text(role.as_str().to_owned())))
            .collect::<Vec<_>>();
        let _ = write!(where_sql, " AND d.role IN ({})", placeholders.join(", "));
    }
    if let Some(since) = since_ms {
        let p = push_param(params, Value::Integer(since));
        let _ = write!(where_sql, " AND d.committed_at_ms >= {p}");
    }
    if let Some(until) = until_ms {
        let p = push_param(params, Value::Integer(until));
        let _ = write!(where_sql, " AND d.committed_at_ms <= {p}");
    }
}

fn count_distinct_messages(
    conn: &Connection,
    query: PlannedMatch<'_>,
    scope: &ScopeSql<'_>,
) -> Result<u64, SearchError> {
    let mut params = scope.params.clone();
    let match_p = push_param(&mut params, Value::Text(query.expression.to_owned()));
    let with_prefix = if scope.cte_prefix.is_empty() {
        String::new()
    } else {
        format!("WITH {} ", scope.cte_prefix)
    };
    let sql = format!(
        "{with_prefix}SELECT COUNT(*) FROM (
            SELECT 1
            FROM {source}
            WHERE documents_fts MATCH {match_p}
              AND NOT EXISTS (SELECT 1 FROM deleted_sessions ds WHERE ds.session_id = d.session_id)
              {where_sql}
            GROUP BY d.session_id, d.source_conversation_id, d.entry_id
        )",
        source = scope.match_source(query.documents),
        where_sql = scope.where_sql,
    );
    let count: i64 = conn
        .query_row(&sql, params_from_iter(params), |row| row.get(0))
        .map_err(|error| map_sqlite_error(&error, "count distinct search hits"))?;
    to_u64(count, "search hit count")
}

fn bucket_by_month(
    conn: &Connection,
    query: PlannedMatch<'_>,
    scope: &ScopeSql<'_>,
) -> Result<BTreeMap<String, u64>, SearchError> {
    let mut params = scope.params.clone();
    let match_p = push_param(&mut params, Value::Text(query.expression.to_owned()));
    let with_prefix = if scope.cte_prefix.is_empty() {
        String::new()
    } else {
        format!("WITH {}, ", scope.cte_prefix)
    };
    let sql = format!(
        "{with_prefix}dedup_messages AS (
            SELECT d.session_id, d.source_conversation_id, d.entry_id, MIN(d.committed_at_ms) AS committed_at_ms
            FROM {source}
            WHERE documents_fts MATCH {match_p}
              AND NOT EXISTS (SELECT 1 FROM deleted_sessions ds WHERE ds.session_id = d.session_id)
              {where_sql}
            GROUP BY d.session_id, d.source_conversation_id, d.entry_id
        )
        SELECT strftime(
            '%Y-%m',
            CASE
                WHEN committed_at_ms >= 0 OR committed_at_ms % 1000 = 0 THEN committed_at_ms / 1000
                ELSE (committed_at_ms / 1000) - 1
            END,
            'unixepoch'
        ) AS month_bucket,
        COUNT(*)
        FROM dedup_messages
        GROUP BY month_bucket
        ORDER BY month_bucket ASC",
        source = scope.match_source(query.documents),
        where_sql = scope.where_sql,
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| map_sqlite_error(&error, "prepare month buckets"))?;
    let rows = stmt
        .query_map(params_from_iter(params), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(|error| map_sqlite_error(&error, "query month buckets"))?;
    let mut buckets = BTreeMap::new();
    for row in rows {
        let (month, count) = row.map_err(|error| map_sqlite_error(&error, "read month bucket"))?;
        buckets.insert(month, to_u64(count, "month bucket count")?);
    }
    Ok(buckets)
}

fn empty_precheck_terms(terms: &[String]) -> BTreeMap<String, PrecheckTermMatch> {
    let mut results = BTreeMap::new();
    for term in terms {
        results
            .entry(term.clone())
            .or_insert_with(|| PrecheckTermMatch::Matches {
                message_count: 0,
                candidates: Vec::new(),
            });
    }
    results
}

fn run_precheck_queries(
    tx: &Connection,
    scope_clause: &ScopeSql<'_>,
    terms: &[String],
    rare_max_messages: usize,
    fetch_limit_i64: i64,
    interrupt: Option<&InterruptCondition>,
) -> Result<BTreeMap<String, PrecheckTermMatch>, SearchError> {
    let cte_header = if scope_clause.cte_prefix.is_empty() {
        String::new()
    } else {
        format!("WITH {} ", scope_clause.cte_prefix)
    };
    let match_p = scope_clause.params.len() + 1;
    let limit_p = scope_clause.params.len() + 2;
    let df_join_sql = scope_clause.join_sql.strip_prefix("JOIN ").map_or_else(
        || scope_clause.join_sql.clone(),
        |rest| format!("CROSS JOIN {rest}"),
    );
    let df_sql = format!(
        "{cte_header}SELECT DISTINCT d.session_id, d.source_conversation_id, d.entry_id
         FROM documents_fts
         CROSS JOIN documents d ON d.rowid = documents_fts.rowid
         {df_join_sql}
         WHERE documents_fts MATCH ?{match_p}
           AND NOT EXISTS (SELECT 1 FROM deleted_sessions ds WHERE ds.session_id = d.session_id)
           {where_sql}
         LIMIT ?{limit_p}",
        where_sql = scope_clause.where_sql,
    );
    let mut df_stmt = tx
        .prepare(&df_sql)
        .map_err(|error| map_sqlite_error(&error, "prepare precheck df probe"))?;
    let mut df_params = scope_clause.params.clone();
    let phrase_idx = df_params.len();
    df_params.push(Value::Null);
    df_params.push(Value::Integer(fetch_limit_i64));

    let mut results = BTreeMap::new();
    for term in terms {
        if let Some(cond) = interrupt {
            cond.check()?;
        }
        if results.contains_key(term) {
            continue;
        }
        let Some(phrase) = compile_single_term(term)? else {
            results.insert(
                term.clone(),
                PrecheckTermMatch::Matches {
                    message_count: 0,
                    candidates: Vec::new(),
                },
            );
            continue;
        };
        df_params[phrase_idx] = Value::Text(phrase.clone());
        let keys = probe_precheck_keys(&mut df_stmt, &df_params)?;
        let entry = if keys.len() > rare_max_messages {
            PrecheckTermMatch::TooFrequent
        } else if keys.is_empty() {
            PrecheckTermMatch::Matches {
                message_count: 0,
                candidates: Vec::new(),
            }
        } else {
            let candidates = fetch_precheck_candidates_for_keys(tx, scope_clause, &phrase, &keys)?;
            PrecheckTermMatch::Matches {
                message_count: candidates.len(),
                candidates,
            }
        };
        results.insert(term.clone(), entry);
    }
    Ok(results)
}

fn probe_precheck_keys(
    stmt: &mut rusqlite::Statement<'_>,
    params: &[Value],
) -> Result<Vec<(String, String, i64)>, SearchError> {
    let rows = stmt
        .query_map(params_from_iter(params.iter()), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .map_err(|error| map_sqlite_error(&error, "execute precheck df probe"))?;
    let mut keys = Vec::new();
    for row in rows {
        keys.push(row.map_err(|error| map_sqlite_error(&error, "read precheck df key"))?);
    }
    Ok(keys)
}

fn build_precheck_candidates_query(
    scope: &ScopeSql<'_>,
    keys: &[(String, String, i64)],
    match_expr: &str,
    start_marker: &str,
    end_marker: &str,
) -> (String, Vec<Value>) {
    let mut params = scope.params.clone();
    let mut values_sql = String::new();
    for (idx, (session_id, conv_id, entry_id)) in keys.iter().enumerate() {
        if idx > 0 {
            values_sql.push_str(", ");
        }
        let s_p = push_param(&mut params, Value::Text(session_id.clone()));
        let c_p = push_param(&mut params, Value::Text(conv_id.clone()));
        let e_p = push_param(&mut params, Value::Integer(*entry_id));
        let _ = write!(values_sql, "({s_p}, {c_p}, {e_p})");
    }
    let match_p = push_param(&mut params, Value::Text(match_expr.to_owned()));
    let start_p = push_param(&mut params, Value::Text(start_marker.to_owned()));
    let end_p = push_param(&mut params, Value::Text(end_marker.to_owned()));
    let sql = format!(
        "WITH {prefix}, target_msgs(session_id, source_conversation_id, entry_id) AS (VALUES {values_sql}),
        scoped_matches AS (
            SELECT
                d.rowid AS doc_rowid,
                d.session_id,
                d.source_conversation_id,
                d.entry_id,
                d.message_ordinal,
                d.message_id,
                d.committed_at_ms,
                d.role,
                d.part_index,
                d.tool_name,
                bm25(documents_fts) AS rank_score,
                highlight(documents_fts, 0, {start_p}, {end_p}) AS marked_text
            FROM documents_fts
            CROSS JOIN documents d ON d.rowid = documents_fts.rowid
            {join}
            WHERE documents_fts MATCH {match_p} {filters}
              AND (d.session_id, d.source_conversation_id, d.entry_id) IN (
                  SELECT session_id, source_conversation_id, entry_id FROM target_msgs
              )
        ),
        deduped AS (
            SELECT *,
                ROW_NUMBER() OVER (
                    PARTITION BY session_id, source_conversation_id, entry_id
                    ORDER BY rank_score ASC, part_index ASC, doc_rowid ASC
                ) AS rn
            FROM scoped_matches
        )
        SELECT
            committed_at_ms, message_id, source_conversation_id,
            message_ordinal, role, tool_name, marked_text
        FROM deduped
        WHERE rn = 1
        ORDER BY rank_score ASC, committed_at_ms DESC, message_ordinal DESC, session_id ASC, source_conversation_id ASC, entry_id ASC",
        prefix = scope.cte_prefix, join = scope.join_sql, filters = scope.where_sql,
    );
    (sql, params)
}

fn fetch_precheck_candidates_for_keys(
    conn: &Connection,
    scope: &ScopeSql<'_>,
    match_expr: &str,
    keys: &[(String, String, i64)],
) -> Result<Vec<PrecheckCandidateRow>, SearchError> {
    let nonce = Uuid::new_v4().simple();
    let start_marker = format!("{HIGHLIGHT_START_SENTINEL}{nonce}{HIGHLIGHT_END_SENTINEL}");
    let end_marker = format!("{HIGHLIGHT_END_SENTINEL}{nonce}{HIGHLIGHT_START_SENTINEL}");
    let (sql, params) =
        build_precheck_candidates_query(scope, keys, match_expr, &start_marker, &end_marker);

    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| map_sqlite_error(&error, "prepare precheck query"))?;
    let rows = stmt
        .query_map(params_from_iter(params), |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, String>(6)?,
            ))
        })
        .map_err(|error| map_sqlite_error(&error, "execute precheck query"))?;

    let mut candidates = Vec::new();
    for row in rows {
        let (
            committed_at_ms,
            message_id,
            source_conversation_id,
            ordinal,
            role_raw,
            tool_name,
            marked_text,
        ) = row.map_err(|error| map_sqlite_error(&error, "read precheck candidate row"))?;
        let role = SearchMessageRole::parse(&role_raw)
            .ok_or_else(|| SearchError::IndexCorrupt(format!("invalid role `{role_raw}`")))?;
        let excerpt_text = build_plain_excerpt(
            &marked_text,
            &start_marker,
            &end_marker,
            DEFAULT_EXCERPT_MAX_CHARS,
        )
        .text;
        candidates.push(PrecheckCandidateRow {
            committed_at_ms,
            message_id: MessageId::new(message_id),
            source_conversation_id: ConversationId::new(source_conversation_id),
            message_ordinal: to_u64(ordinal, "precheck message_ordinal")?,
            role,
            tool_name,
            excerpt_text,
        });
    }
    Ok(candidates)
}

fn fetch_page_hits(
    conn: &Connection,
    query: PlannedMatch<'_>,
    scope_sql: &ScopeSql<'_>,
    ranking: RankingMode,
    half_life_ms: Option<f64>,
    offset_i64: i64,
    limit_i64: i64,
) -> Result<Vec<SearchHit>, SearchError> {
    let nonce = Uuid::new_v4().simple();
    let start_marker = format!("{HIGHLIGHT_START_SENTINEL}{nonce}{HIGHLIGHT_END_SENTINEL}");
    let end_marker = format!("{HIGHLIGHT_END_SENTINEL}{nonce}{HIGHLIGHT_START_SENTINEL}");

    let mut params = scope_sql.params.clone();
    let match_p = push_param(&mut params, Value::Text(query.expression.to_owned()));
    let start_p = push_param(&mut params, Value::Text(start_marker.clone()));
    let end_p = push_param(&mut params, Value::Text(end_marker.clone()));

    let score_expr = match (ranking, half_life_ms) {
        (RankingMode::RecencyWeightedBm25 { now_ms, .. }, Some(half_life)) => {
            let now_p = push_param(&mut params, Value::Integer(now_ms));
            let hl_p = push_param(&mut params, Value::Real(half_life));
            format!(
                "bm25(documents_fts) * rustx_recency_decay(max(0, {now_p} - d.committed_at_ms), {hl_p})"
            )
        }
        _ => "bm25(documents_fts)".to_owned(),
    };

    let limit_p = push_param(&mut params, Value::Integer(limit_i64));
    let offset_p = push_param(&mut params, Value::Integer(offset_i64));

    let cte_header = if scope_sql.cte_prefix.is_empty() {
        "WITH ".to_owned()
    } else {
        format!("WITH {}, ", scope_sql.cte_prefix)
    };
    let sql = format!(
        "{cte_header}scoped_matches AS (
            SELECT
                d.rowid AS doc_rowid,
                d.session_id,
                d.source_conversation_id,
                d.entry_id,
                d.message_ordinal,
                d.message_id,
                d.anchor_message_id,
                d.committed_at_ms,
                d.role,
                d.part_kind,
                d.part_index,
                d.tool_name,
                d.tool_id,
                d.tool_call_id,
                d.tool_occurrence_assistant_message_id,
                d.tool_occurrence_block_index,
                {score_expr} AS rank_score,
                highlight(documents_fts, 0, {start_p}, {end_p}) AS marked_text
            FROM {source}
            WHERE documents_fts MATCH {match_p}
              AND NOT EXISTS (SELECT 1 FROM deleted_sessions ds WHERE ds.session_id = d.session_id)
              {where_sql}
        ),
        deduped AS (
            SELECT *,
                ROW_NUMBER() OVER (
                    PARTITION BY session_id, source_conversation_id, entry_id
                    ORDER BY rank_score ASC, part_index ASC, doc_rowid ASC
                ) AS rn
            FROM scoped_matches
        )
        SELECT
            session_id, source_conversation_id, entry_id, message_ordinal,
            message_id, anchor_message_id, committed_at_ms, role, part_kind,
            part_index, tool_name, tool_id, tool_call_id,
            tool_occurrence_assistant_message_id, tool_occurrence_block_index,
            rank_score, marked_text
        FROM deduped
        WHERE rn = 1
        ORDER BY rank_score ASC, committed_at_ms DESC, message_ordinal DESC, session_id ASC, source_conversation_id ASC, entry_id ASC
        LIMIT {limit_p} OFFSET {offset_p}",
        source = scope_sql.match_source(query.documents),
        where_sql = scope_sql.where_sql,
    );

    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| map_sqlite_error(&error, "prepare search page query"))?;
    let rows = stmt
        .query_map(params_from_iter(params), read_raw_hit_row)
        .map_err(|error| map_sqlite_error(&error, "execute search page query"))?;

    let mut hits = Vec::new();
    for row in rows {
        let raw = row.map_err(|error| map_sqlite_error(&error, "read search hit row"))?;
        hits.push(decode_search_hit(raw, &start_marker, &end_marker)?);
    }
    Ok(hits)
}

struct RawHitRow {
    session_id: String,
    source_conversation_id: String,
    entry_id: i64,
    message_ordinal: i64,
    message_id: String,
    anchor_message_id: String,
    committed_at_ms: i64,
    role_raw: String,
    part_kind_raw: String,
    part_index_raw: i64,
    tool_name: Option<String>,
    tool_id: Option<String>,
    tool_call_id: Option<String>,
    occ_assistant: Option<String>,
    occ_block: Option<i64>,
    raw_score: f64,
    marked_text: String,
}

fn read_raw_hit_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawHitRow> {
    Ok(RawHitRow {
        session_id: row.get(0)?,
        source_conversation_id: row.get(1)?,
        entry_id: row.get(2)?,
        message_ordinal: row.get(3)?,
        message_id: row.get(4)?,
        anchor_message_id: row.get(5)?,
        committed_at_ms: row.get(6)?,
        role_raw: row.get(7)?,
        part_kind_raw: row.get(8)?,
        part_index_raw: row.get(9)?,
        tool_name: row.get(10)?,
        tool_id: row.get(11)?,
        tool_call_id: row.get(12)?,
        occ_assistant: row.get(13)?,
        occ_block: row.get(14)?,
        raw_score: row.get(15)?,
        marked_text: row.get(16)?,
    })
}

fn decode_search_hit(
    raw: RawHitRow,
    start_marker: &str,
    end_marker: &str,
) -> Result<SearchHit, SearchError> {
    let role = SearchMessageRole::parse(&raw.role_raw)
        .ok_or_else(|| SearchError::IndexCorrupt(format!("invalid role `{}`", raw.role_raw)))?;
    let part_kind = DocumentPartKind::parse(&raw.part_kind_raw).ok_or_else(|| {
        SearchError::IndexCorrupt(format!("invalid part_kind `{}`", raw.part_kind_raw))
    })?;
    let part_index = u32::try_from(raw.part_index_raw)
        .map_err(|_| SearchError::IndexCorrupt("invalid part_index".to_owned()))?;
    let tool_occurrence = match (raw.occ_assistant, raw.occ_block) {
        (Some(assistant_message_id), Some(block_index)) => {
            let block_idx = u32::try_from(block_index).map_err(|_| {
                SearchError::IndexCorrupt("invalid tool_occurrence_block_index".to_owned())
            })?;
            Some(ToolOccurrenceAnchor {
                assistant_message_id: MessageId::new(assistant_message_id),
                block_index: ContentBlockIndex::new(block_idx),
            })
        }
        (None, None) => None,
        _ => {
            return Err(SearchError::IndexCorrupt(
                "partial tool occurrence anchor".to_owned(),
            ));
        }
    };
    let score = if raw.raw_score == 0.0 {
        0.0
    } else {
        -raw.raw_score
    };
    let excerpt = build_plain_excerpt(
        &raw.marked_text,
        start_marker,
        end_marker,
        DEFAULT_EXCERPT_MAX_CHARS,
    );

    Ok(SearchHit {
        session_id: SessionId::new(raw.session_id),
        source_conversation_id: ConversationId::new(raw.source_conversation_id),
        entry_id: to_u64(raw.entry_id, "hit entry_id")?,
        message_ordinal: to_u64(raw.message_ordinal, "hit message_ordinal")?,
        message_id: MessageId::new(raw.message_id),
        anchor_message_id: MessageId::new(raw.anchor_message_id),
        committed_at_ms: raw.committed_at_ms,
        role,
        part_kind,
        part_index,
        tool_name: raw.tool_name,
        tool_id: raw.tool_id.map(ToolId::new),
        tool_call_id: raw.tool_call_id.map(ToolCallId::new),
        tool_occurrence,
        score,
        excerpt,
    })
}

fn insert_batch_documents(
    tx: &Connection,
    current_through: u64,
    documents: &[super::types::ExtractedSearchDocument],
) -> Result<usize, SearchError> {
    let mut insert_stmt = tx
        .prepare_cached(
            "INSERT OR IGNORE INTO documents (
                session_id, source_conversation_id, entry_id, message_ordinal,
                message_id, anchor_message_id, committed_at_ms, role, part_kind,
                part_index, tool_name, tool_id, tool_call_id,
                tool_occurrence_assistant_message_id, tool_occurrence_block_index,
                indexed_text
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        )
        .map_err(|error| map_sqlite_error(&error, "prepare document insert"))?;

    let mut inserted_documents = 0usize;
    for doc in documents {
        if doc.entry_id <= current_through {
            continue;
        }
        let indexed_text = split_cjk(&doc.plain_text);
        let occ_assistant = doc
            .tool_occurrence
            .as_ref()
            .map(|occ| occ.assistant_message_id.as_str());
        let occ_block = doc
            .tool_occurrence
            .as_ref()
            .map(|occ| i64::from(occ.block_index.get()));
        let changes = insert_stmt
            .execute(params![
                doc.session_id.as_str(),
                doc.source_conversation_id.as_str(),
                to_i64(doc.entry_id, "document entry_id")?,
                to_i64(doc.message_ordinal, "document message_ordinal")?,
                doc.message_id.as_str(),
                doc.anchor_message_id.as_str(),
                doc.committed_at_ms,
                doc.role.as_str(),
                doc.part_kind.as_str(),
                i64::from(doc.part_index),
                doc.tool_name.as_deref(),
                doc.tool_id.as_ref().map(ToolId::as_str),
                doc.tool_call_id.as_ref().map(ToolCallId::as_str),
                occ_assistant,
                occ_block,
                indexed_text,
            ])
            .map_err(|error| map_sqlite_error(&error, "insert search document"))?;
        inserted_documents = inserted_documents.saturating_add(changes);
    }
    Ok(inserted_documents)
}

fn delete_excluded_tool_occurrences_across_session(
    tx: &Connection,
    session_id: &SessionId,
    occurrences: &[ToolOccurrenceAnchor],
) -> Result<(), SearchError> {
    if occurrences.is_empty() {
        return Ok(());
    }
    let mut delete_stmt = tx
        .prepare_cached(
            "DELETE FROM documents
             WHERE session_id = ?1
               AND tool_occurrence_assistant_message_id = ?2
               AND tool_occurrence_block_index = ?3",
        )
        .map_err(|error| map_sqlite_error(&error, "prepare excluded tool delete"))?;
    for occ in occurrences {
        delete_stmt
            .execute(params![
                session_id.as_str(),
                occ.assistant_message_id.as_str(),
                i64::from(occ.block_index.get()),
            ])
            .map_err(|error| map_sqlite_error(&error, "delete excluded recall tool"))?;
    }
    Ok(())
}

fn push_param(params: &mut Vec<Value>, value: Value) -> String {
    params.push(value);
    format!("?{}", params.len())
}

fn validate_batch(batch: CommittedBatch<'_>) -> Result<(), SearchError> {
    if batch.examined_through < batch.after_entry_id {
        return Err(SearchError::InvalidBatch(
            "examined_through must be >= after_entry_id".to_owned(),
        ));
    }
    for doc in batch.documents {
        if &doc.session_id != batch.session_id {
            return Err(SearchError::InvalidBatch(
                "document session_id does not match batch".to_owned(),
            ));
        }
        if &doc.source_conversation_id != batch.conversation_id {
            return Err(SearchError::InvalidBatch(
                "document source_conversation_id does not match batch".to_owned(),
            ));
        }
        if doc.entry_id <= batch.after_entry_id || doc.entry_id > batch.examined_through {
            return Err(SearchError::InvalidBatch(format!(
                "document entry_id {} outside ({}, {}]",
                doc.entry_id, batch.after_entry_id, batch.examined_through
            )));
        }
    }
    Ok(())
}

fn configure_busy_and_pragmas(
    connection: &Connection,
    busy_timeout: Duration,
    read_only: bool,
) -> Result<(), SearchError> {
    connection
        .busy_timeout(busy_timeout)
        .map_err(|error| map_sqlite_error(&error, "configure busy_timeout"))?;
    let sql = if read_only {
        "PRAGMA query_only = ON; PRAGMA foreign_keys = ON;"
    } else {
        "PRAGMA foreign_keys = ON; PRAGMA synchronous = NORMAL;"
    };
    retry_sqlite_busy(busy_timeout, "configure search index pragmas", || {
        connection.execute_batch(sql)
    })
}

fn is_sqlite_busy_or_locked(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}

pub(super) fn sleep_retry(backoff: &mut Duration, deadline: Instant) {
    let remaining = deadline.saturating_duration_since(Instant::now());
    std::thread::sleep((*backoff).min(remaining));
    *backoff = (*backoff * 2).min(Duration::from_millis(50));
}

fn retry_sqlite_busy<T>(
    busy_timeout: Duration,
    context: &str,
    mut op: impl FnMut() -> rusqlite::Result<T>,
) -> Result<T, SearchError> {
    let deadline = Instant::now() + busy_timeout;
    let mut backoff = Duration::from_millis(2);
    loop {
        match op() {
            Ok(value) => return Ok(value),
            Err(error) if is_sqlite_busy_or_locked(&error) && Instant::now() < deadline => {
                sleep_retry(&mut backoff, deadline);
            }
            Err(error) => return Err(map_sqlite_error(&error, context)),
        }
    }
}

fn init_or_validate_immediate(
    connection: &mut Connection,
    busy_timeout: Duration,
) -> Result<(), SearchError> {
    let deadline = Instant::now() + busy_timeout;
    let mut backoff = Duration::from_millis(2);
    loop {
        match connection.transaction_with_behavior(TransactionBehavior::Immediate) {
            Ok(tx) => {
                let fresh = match probe_is_fresh_raw(&tx) {
                    Ok(fresh) => fresh,
                    Err(error) if is_sqlite_busy_or_locked(&error) && Instant::now() < deadline => {
                        drop(tx);
                        sleep_retry(&mut backoff, deadline);
                        continue;
                    }
                    Err(error) => return Err(map_sqlite_error(&error, "probe search index")),
                };
                if fresh {
                    initialize_schema(&tx)?;
                } else {
                    validate_schema_identity(&tx)?;
                }
                match tx.commit() {
                    Ok(()) => return Ok(()),
                    Err(error) if is_sqlite_busy_or_locked(&error) && Instant::now() < deadline => {
                        sleep_retry(&mut backoff, deadline);
                    }
                    Err(error) => return Err(map_sqlite_error(&error, "commit index init")),
                }
            }
            Err(error) if is_sqlite_busy_or_locked(&error) && Instant::now() < deadline => {
                sleep_retry(&mut backoff, deadline);
            }
            Err(error) => return Err(map_sqlite_error(&error, "begin index init")),
        }
    }
}

fn register_functions(connection: &Connection) -> Result<(), SearchError> {
    connection
        .create_scalar_function(
            "rustx_recency_decay",
            2,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| {
                let age_ms = ctx.get::<f64>(0)?.max(0.0);
                let half_life_ms = ctx.get::<f64>(1)?;
                if !half_life_ms.is_finite() || half_life_ms <= 0.0 {
                    return Ok(1.0_f64);
                }
                Ok(0.5_f64.powf(age_ms / half_life_ms))
            },
        )
        .map_err(|error| map_sqlite_error(&error, "register recency decay function"))
}

fn probe_is_fresh_raw(connection: &Connection) -> rusqlite::Result<bool> {
    let (app_id, version, obj_count): (i32, i32, i64) = connection.query_row(
        "SELECT
            (SELECT application_id FROM pragma_application_id),
            (SELECT user_version FROM pragma_user_version),
            (SELECT COUNT(*) FROM sqlite_schema)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    Ok(app_id == 0 && version == 0 && obj_count == 0)
}

fn initialize_schema(conn: &Connection) -> Result<(), SearchError> {
    conn.execute_batch(SCHEMA_SQL)
        .map_err(|error| map_sqlite_error(&error, "create search index schema"))?;
    let epoch = Uuid::new_v4().to_string();
    for (key, value) in [
        ("format_id", FORMAT_ID),
        ("tokenizer_id", TOKENIZER_ID),
        ("index_epoch", epoch.as_str()),
        ("revision", "0"),
    ] {
        conn.execute(
            "INSERT INTO index_meta (key, value) VALUES (?1, ?2)",
            params![key, value],
        )
        .map_err(|error| map_sqlite_error(&error, "seed index_meta"))?;
    }
    conn.execute_batch(&format!(
        "PRAGMA application_id = {APPLICATION_ID}; PRAGMA user_version = {USER_VERSION};"
    ))
    .map_err(|error| map_sqlite_error(&error, "stamp search index header"))
}

fn validate_schema_snapshot(conn: &mut Connection) -> Result<(), SearchError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .map_err(|error| map_sqlite_error(&error, "begin search schema snapshot"))?;
    validate_schema_identity(&tx)
}

fn validate_schema_identity(conn: &rusqlite::Transaction<'_>) -> Result<(), SearchError> {
    let (app_id, version): (i32, i32) = conn
        .query_row(
            "SELECT
                (SELECT application_id FROM pragma_application_id),
                (SELECT user_version FROM pragma_user_version)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|error| map_sqlite_error(&error, "read search index identity"))?;
    if app_id != APPLICATION_ID {
        return Err(SearchError::IncompatibleFormat(format!(
            "unexpected application_id {app_id:#x}, expected {APPLICATION_ID:#x}"
        )));
    }
    if version != USER_VERSION {
        return Err(SearchError::IncompatibleFormat(format!(
            "unexpected user_version {version}, expected {USER_VERSION}"
        )));
    }

    let tables = collect_schema_names(conn, "table")?;
    let expected_tables: BTreeSet<&str> = EXPECTED_TABLES.iter().copied().collect();
    let actual_tables: BTreeSet<&str> = tables.iter().map(String::as_str).collect();
    if actual_tables != expected_tables {
        return Err(SearchError::IncompatibleFormat(format!(
            "unexpected table set: {actual_tables:?}"
        )));
    }

    let triggers = collect_schema_names(conn, "trigger")?;
    let expected_triggers: BTreeSet<&str> = EXPECTED_TRIGGERS.iter().copied().collect();
    let actual_triggers: BTreeSet<&str> = triggers.iter().map(String::as_str).collect();
    if actual_triggers != expected_triggers {
        return Err(SearchError::IncompatibleFormat(format!(
            "unexpected trigger set: {actual_triggers:?}"
        )));
    }

    let format_id = read_meta_value(conn, "format_id")?;
    if format_id.as_deref() != Some(FORMAT_ID) {
        return Err(SearchError::IncompatibleFormat(format!(
            "unexpected format_id {format_id:?}, expected {FORMAT_ID}"
        )));
    }
    let tokenizer_id = read_meta_value(conn, "tokenizer_id")?;
    if tokenizer_id.as_deref() != Some(TOKENIZER_ID) {
        return Err(SearchError::IncompatibleFormat(format!(
            "unexpected tokenizer_id {tokenizer_id:?}, expected {TOKENIZER_ID}"
        )));
    }
    let _ = read_revision(conn)?;
    Ok(())
}

fn collect_schema_names(conn: &Connection, kind: &str) -> Result<Vec<String>, SearchError> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_schema WHERE type = ?1 ORDER BY name ASC")
        .map_err(|error| map_sqlite_error(&error, "list sqlite_schema"))?;
    let rows = stmt
        .query_map(params![kind], |row| row.get::<_, String>(0))
        .map_err(|error| map_sqlite_error(&error, "query sqlite_schema"))?;
    let mut names = Vec::new();
    for row in rows {
        names.push(row.map_err(|error| map_sqlite_error(&error, "read sqlite_schema name"))?);
    }
    Ok(names)
}

fn read_meta_value(conn: &Connection, key: &str) -> Result<Option<String>, SearchError> {
    conn.query_row(
        "SELECT value FROM index_meta WHERE key = ?1",
        params![key],
        |row| row.get(0),
    )
    .optional()
    .map_err(|error| map_sqlite_error(&error, "read index_meta"))
}

fn read_revision(conn: &Connection) -> Result<IndexRevision, SearchError> {
    let (epoch, revision) = conn
        .query_row(
            "SELECT (SELECT value FROM index_meta WHERE key='index_epoch'),
                (SELECT value FROM index_meta WHERE key='revision')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|error| map_sqlite_error(&error, "read revision"))?;
    parse_revision(epoch, revision)
}

fn parse_revision(
    epoch: Option<String>,
    revision: Option<String>,
) -> Result<IndexRevision, SearchError> {
    let epoch = epoch
        .filter(|value| !value.is_empty())
        .ok_or_else(|| SearchError::IndexCorrupt("missing index_epoch".to_owned()))?;
    let revision_raw =
        revision.ok_or_else(|| SearchError::IndexCorrupt("missing revision".to_owned()))?;
    let revision = revision_raw
        .parse::<u64>()
        .map_err(|_| SearchError::IndexCorrupt(format!("invalid revision `{revision_raw}`")))?;
    Ok(IndexRevision {
        index_epoch: epoch,
        revision,
    })
}

fn bump_revision(conn: &Connection, current: &IndexRevision) -> Result<IndexRevision, SearchError> {
    let next = current
        .revision
        .checked_add(1)
        .ok_or_else(|| SearchError::Unavailable("search index revision overflow".to_owned()))?;
    conn.execute(
        "UPDATE index_meta SET value = ?1 WHERE key = 'revision'",
        params![next.to_string()],
    )
    .map_err(|error| map_sqlite_error(&error, "bump index revision"))?;
    Ok(IndexRevision {
        index_epoch: current.index_epoch.clone(),
        revision: next,
    })
}

fn is_session_deleted(conn: &Connection, session_id: &SessionId) -> Result<bool, SearchError> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM deleted_sessions WHERE session_id = ?1 LIMIT 1",
            params![session_id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| map_sqlite_error(&error, "check deleted_sessions"))?;
    Ok(found.is_some())
}

struct CursorSnapshot {
    revision: IndexRevision,
    through: u64,
    generation: u64,
    deleted: bool,
    retired: Option<bool>,
}

fn read_cursor_snapshot(
    conn: &Connection,
    session_id: &SessionId,
    conversation_id: &ConversationId,
) -> Result<CursorSnapshot, SearchError> {
    let (epoch, revision, through, generation, deleted, retired) = conn
        .prepare_cached(
            "SELECT m.epoch, m.revision, coalesce(c.examined_through,0), coalesce(c.generation,0),
                   EXISTS(SELECT 1 FROM deleted_sessions WHERE session_id=?1), l.retired
            FROM (SELECT (SELECT value FROM index_meta WHERE key='index_epoch') AS epoch,
                         (SELECT value FROM index_meta WHERE key='revision') AS revision) m
            LEFT JOIN cursors c ON c.session_id=?1 AND c.conversation_id=?2 AND c.index_epoch=m.epoch
            LEFT JOIN conversation_lineage l ON l.session_id=?1 AND l.conversation_id=?2",
        )
        .and_then(|mut stmt| {
            stmt.query_row(
                params![session_id.as_str(), conversation_id.as_str()],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
        })
        .map_err(|error| map_sqlite_error(&error, "read index cursor snapshot"))?;
    Ok(CursorSnapshot {
        revision: parse_revision(epoch, revision)?,
        through: to_u64(through, "cursor examined_through")?,
        generation: to_u64(generation, "cursor generation")?,
        deleted,
        retired,
    })
}

pub(crate) fn rebuild_atomically(path: &Path) -> Result<(), SearchError> {
    ensure_private_parent(path)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("index.sqlite");
    let temp_path = parent.join(format!(".{file_name}.rebuild.{}", Uuid::new_v4().simple()));

    let build_result = (|| -> Result<(), SearchError> {
        ensure_private_file(&temp_path)?;
        {
            let temp_conn = Connection::open_with_flags(
                &temp_path,
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
            )
            .map_err(|error| map_sqlite_error(&error, "open rebuild temp index"))?;
            configure_busy_and_pragmas(&temp_conn, DEFAULT_BUSY_TIMEOUT, false)?;
            let tx = temp_conn
                .unchecked_transaction()
                .map_err(|error| map_sqlite_error(&error, "begin rebuild temp init"))?;
            initialize_schema(&tx)?;
            tx.commit()
                .map_err(|error| map_sqlite_error(&error, "commit rebuild temp init"))?;
        }

        fs::File::open(&temp_path)
            .and_then(|file| file.sync_all())
            .map_err(|error| {
                SearchError::TransientStorage(format!("fsync rebuild temp: {error}"))
            })?;

        // Remove -shm first (SQLite recreates it from -wal if we abort), then -journal.
        remove_sidecar_if_exists(&sidecar_path(path, "-shm"), "remove stale shm sidecar")?;
        remove_sidecar_if_exists(
            &sidecar_path(path, "-journal"),
            "remove stale journal sidecar",
        )?;

        let wal_path = sidecar_path(path, "-wal");
        let wal_backup_path = parent.join(format!(
            ".{file_name}-wal.stale.{}",
            Uuid::new_v4().simple()
        ));
        let wal_moved = match fs::rename(&wal_path, &wal_backup_path) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                return Err(SearchError::TransientStorage(format!(
                    "backup stale wal sidecar {}: {error}",
                    wal_path.display()
                )));
            }
        };

        if let Err(error) = fs::rename(&temp_path, path) {
            if wal_moved {
                let _ = fs::rename(&wal_backup_path, &wal_path);
            }
            return Err(SearchError::TransientStorage(format!(
                "rename rebuilt index into place: {error}"
            )));
        }
        if wal_moved && let Err(error) = fs::remove_file(&wal_backup_path) {
            tracing::warn!(
                path = %wal_backup_path.display(),
                %error,
                "Failed to remove stale WAL backup after index rebuild"
            );
        }
        #[cfg(unix)]
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();

    if build_result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    build_result
}

fn remove_sidecar_if_exists(sidecar: &Path, context: &str) -> Result<(), SearchError> {
    match fs::remove_file(sidecar) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(SearchError::TransientStorage(format!(
            "{context} {}: {error}",
            sidecar.display()
        ))),
    }
}

fn sidecar_path(base: &Path, suffix: &str) -> std::path::PathBuf {
    let mut os = base.as_os_str().to_os_string();
    os.push(suffix);
    std::path::PathBuf::from(os)
}

fn ensure_private_parent(path: &Path) -> Result<(), SearchError> {
    let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Ok(());
    };
    if !parent.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder.create(parent).map_err(|error| {
                SearchError::TransientStorage(format!(
                    "create search index dir {}: {error}",
                    parent.display()
                ))
            })?;
        }
        #[cfg(not(unix))]
        fs::create_dir_all(parent).map_err(|error| {
            SearchError::TransientStorage(format!(
                "create search index dir {}: {error}",
                parent.display()
            ))
        })?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let perms = fs::Permissions::from_mode(0o700);
        fs::set_permissions(parent, perms).map_err(|error| {
            SearchError::TransientStorage(format!(
                "chmod search index dir {}: {error}",
                parent.display()
            ))
        })?;
    }
    Ok(())
}

fn ensure_private_file(path: &Path) -> Result<(), SearchError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        // Avoid opening and closing an extra descriptor on an already-existing SQLite file,
        // because close(2) releases POSIX fcntl locks held by SQLite in the same process.
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
        {
            Ok(file) => {
                file.set_permissions(fs::Permissions::from_mode(0o600))
                    .map_err(|error| {
                        SearchError::TransientStorage(format!(
                            "chmod search index file {}: {error}",
                            path.display()
                        ))
                    })?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|err| {
                    SearchError::TransientStorage(format!(
                        "chmod search index file {}: {err}",
                        path.display()
                    ))
                })?;
            }
            Err(error) => {
                return Err(SearchError::TransientStorage(format!(
                    "create search index file {}: {error}",
                    path.display()
                )));
            }
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        match OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(SearchError::TransientStorage(format!(
                "create search index file {}: {error}",
                path.display()
            ))),
        }
    }
}

fn map_sqlite_error(error: &rusqlite::Error, context: &str) -> SearchError {
    match error.sqlite_error_code() {
        Some(ErrorCode::OperationInterrupted) => SearchError::Cancelled,
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => {
            SearchError::IndexCorrupt(format!("{context}: {error}"))
        }
        Some(ErrorCode::CannotOpen) => SearchError::Unavailable(format!("{context}: {error}")),
        _ => SearchError::TransientStorage(format!("{context}: {error}")),
    }
}

fn to_i64(value: u64, label: &str) -> Result<i64, SearchError> {
    i64::try_from(value)
        .map_err(|_| SearchError::InvalidBatch(format!("{label} exceeds i64::MAX: {value}")))
}

fn query_bound_to_i64(value: usize, label: &str) -> Result<i64, SearchError> {
    i64::try_from(value)
        .map_err(|_| SearchError::InvalidQuery(format!("{label} exceeds i64::MAX: {value}")))
}

fn to_u64(value: i64, label: &str) -> Result<u64, SearchError> {
    u64::try_from(value)
        .map_err(|_| SearchError::IndexCorrupt(format!("negative {label}: {value}")))
}

trait OptionalExt<T> {
    fn optional(self) -> Result<Option<T>, rusqlite::Error>;
}

impl<T> OptionalExt<T> for rusqlite::Result<T> {
    fn optional(self) -> Result<Option<T>, rusqlite::Error> {
        match self {
            Ok(value) => Ok(Some(value)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

#[test]
fn schema_check_rejects_a_valid_header_and_format_from_different_snapshots() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("index.sqlite");
    drop(SearchIndexStore::open_or_create(&path).unwrap());
    let writer = Connection::open(&path).unwrap();
    writer
        .execute(
            "UPDATE index_meta SET value='invalid' WHERE key='format_id'",
            [],
        )
        .unwrap();
    let mut reader = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut writer = Some(writer);
    reader
        .authorizer(Some(move |context: AuthContext<'_>| {
            if matches!(
                context.action,
                AuthAction::Read {
                    table_name: "index_meta",
                    ..
                }
            ) && let Some(mut writer) = writer.take()
            {
                let tx = writer.transaction().unwrap();
                tx.pragma_update(None, "user_version", 0).unwrap();
                tx.execute(
                    "UPDATE index_meta SET value=?1 WHERE key='format_id'",
                    [FORMAT_ID],
                )
                .unwrap();
                tx.commit().unwrap();
            }
            Authorization::Allow
        }))
        .unwrap();
    for field in ["format_id", "user_version"] {
        assert!(matches!(
            validate_schema_snapshot(&mut reader),
            Err(SearchError::IncompatibleFormat(message)) if message.contains(field)
        ));
    }
}

#[cfg(test)]
mod measurement;

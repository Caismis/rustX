use super::statements::FixedStatements;
use super::{Arc, AtomicU64, Connection, ConversationStoreError, Mutex, Ordering, storage};

static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
pub struct Owner {
    pub bodies: Arc<rustx_conversation::bodies::CanonicalBodies>,
    pub id: u64,
    pub epoch: AtomicU64,
    pub frontier: AtomicU64,
    pub journal_frontier: AtomicU64,
    versions: Mutex<Option<(u64, u64)>>,
    released_epoch: AtomicU64,
    pub(super) fork: Option<i64>,
    verified_order: AtomicU64,
    inherited_transcript: Mutex<Option<(u64, (i64, i64))>>,
    pub(super) originals: Mutex<Option<super::projection::VerifiedOriginals>>,
    pub history: Mutex<Option<(u64, crate::projection::HistoricalModelInput)>>,
}
impl Owner {
    pub(super) fn new(fork: Option<i64>) -> Arc<Self> {
        Arc::new(Self {
            bodies: Arc::default(),
            id: NEXT_OWNER.fetch_add(1, Ordering::Relaxed),
            epoch: AtomicU64::new(0),
            frontier: AtomicU64::new(0),
            journal_frontier: AtomicU64::new(0),
            versions: Mutex::new(None),
            released_epoch: AtomicU64::new(0),
            fork,
            verified_order: AtomicU64::new(u64::MAX),
            inherited_transcript: Mutex::new(None),
            originals: Mutex::new(None),
            history: Mutex::new(None),
        })
    }
    pub(super) fn invalidate(&self) {
        let _ = self
            .epoch
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1));
    }
    pub(super) fn released(&self) {
        self.released_epoch
            .store(self.epoch.load(Ordering::Acquire), Ordering::Release);
    }
    fn inherited_epoch(
        &self,
        connection: &Connection,
    ) -> Result<Option<u64>, ConversationStoreError> {
        let epoch = self.capture(connection)?;
        // Savepoint rollback does not run the preupdate hook. Never publish
        // evidence from an epoch dirtied inside the current lease.
        Ok(
            (epoch == self.released_epoch.load(Ordering::Acquire) && epoch != u64::MAX)
                .then_some(epoch),
        )
    }
    pub(super) fn ledger_segments(
        &self,
        connection: &Connection,
    ) -> Result<Vec<super::history::LedgerSegment>, ConversationStoreError> {
        let Some(row) = self.fork else {
            return super::history::load_ledger_segments(connection, None);
        };
        let Some(epoch) = self.inherited_epoch(connection)? else {
            return super::history::load_ledger_segments(connection, None);
        };
        let verified = self.verified_order.load(Ordering::Acquire) == epoch;
        let segments = super::history::load_ledger_segments(connection, verified.then_some(row))?;
        if !verified && segments.last().is_some_and(|segment| segment.row == row) {
            self.verified_order.store(epoch, Ordering::Release);
        }
        Ok(segments)
    }
    pub(super) fn inherited_transcript(
        &self,
        connection: &Connection,
    ) -> Result<(i64, i64), ConversationStoreError> {
        let Some(epoch) = self.inherited_epoch(connection)? else {
            return super::forks::transcript_bounds(connection);
        };
        let mut memo = self
            .inherited_transcript
            .lock()
            .map_err(|_| storage("inherited transcript owner"))?;
        if let Some((seen, bounds)) = *memo
            && seen == epoch
        {
            return Ok(bounds);
        }
        let bounds = super::forks::transcript_bounds(connection)?;
        *memo = Some((epoch, bounds));
        Ok(bounds)
    }
    pub fn capture(&self, connection: &Connection) -> Result<u64, ConversationStoreError> {
        // The caller's native read/write transaction must own its SQLite snapshot
        // before sampling the external-connection invalidation token. In WAL,
        // data_version follows the pinned read snapshot; a concurrent commit is
        // observed after that transaction ends, at the next snapshot capture.
        if connection
            .transaction_state(Some(rusqlite::MAIN_DB))
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
            == rusqlite::TransactionState::None
        {
            connection
                .query_row_cached("SELECT rootpage FROM sqlite_schema LIMIT 1", [], |row| {
                    row.get::<_, i64>(0)
                })
                .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        }
        let actual = (
            super::schema::version(connection, "PRAGMA main.data_version")?,
            super::schema::version(connection, "PRAGMA main.schema_version")?,
        );
        let mut versions = self
            .versions
            .lock()
            .map_err(|_| storage("history version owner"))?;
        if versions.is_some_and(|prior| prior != actual) {
            self.invalidate();
        }
        *versions = Some(actual);
        Ok(self.epoch.load(Ordering::Acquire))
    }
}

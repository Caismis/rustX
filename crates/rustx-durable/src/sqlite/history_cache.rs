use super::statements::FixedStatements;
use super::{Arc, AtomicU64, Connection, ConversationStoreError, Mutex, Ordering, storage};

static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
pub struct Owner {
    pub bodies: Arc<rustx_conversation::bodies::CanonicalBodies>,
    pub id: u64,
    pub epoch: Arc<AtomicU64>,
    pub frontier: AtomicU64,
    pub journal_frontier: AtomicU64,
    versions: Mutex<Option<(u64, u64)>>,
    released_epoch: AtomicU64,
    fork: Option<i64>,
    verified_order: AtomicU64,
    inherited_transcript: Mutex<Option<(u64, (i64, i64))>>,
    pub(super) originals: Mutex<Option<super::projection::VerifiedOriginals>>,
    pub history: Mutex<Option<(u64, crate::projection::HistoricalModelInput)>>,
}
struct MutationColumns {
    entry: i32,
    wire: i32,
    record: [i32; 6],
    document_kind: i32,
    context: i32,
    conversation_record: i32,
    conversation: i32,
    parent: [i32; 2],
}
impl MutationColumns {
    fn read(connection: &Connection) -> Result<Self, ConversationStoreError> {
        // Preupdate accessors accept logical schema ordinals, including virtual
        // generated columns. table_info omits and renumbers those columns;
        // table_xinfo preserves the ordinals SQLite converts to stored fields.
        fn columns<const N: usize>(
            statement: &mut rusqlite::Statement<'_>,
            table: &str,
            names: [&str; N],
        ) -> Result<[i32; N], ConversationStoreError> {
            let mut ids = [-1; N];
            let mut rows = statement
                .query([table])
                .map_err(|error| super::sqlite_error(&error, "read history columns"))?;
            while let Some(row) = rows
                .next()
                .map_err(|error| super::sqlite_error(&error, "read history column"))?
            {
                let name: String = row.get(0).map_err(|error| storage(error.to_string()))?;
                if let Some(index) = names.iter().position(|&key| key == name) {
                    ids[index] = row.get(1).map_err(|error| storage(error.to_string()))?;
                }
            }
            if let Some(index) = ids.iter().position(|&id| id < 0) {
                return Err(storage(format!(
                    "missing history column {table}.{}",
                    names[index]
                )));
            }
            Ok(ids)
        }
        let mut statement = connection
            .prepare("SELECT name,cid FROM pragma_table_xinfo(?1)")
            .map_err(|error| super::sqlite_error(&error, "prepare history dependencies"))?;
        let [entry, wire, event, record, context, head, conversation] = columns(
            &mut statement,
            "entries",
            [
                "message_ordinal",
                "wire_sequence",
                "event_id",
                "record",
                "context",
                "head",
                "conversation_id",
            ],
        )?;
        let [conversation_record, parent, through] = columns(
            &mut statement,
            "conversations",
            ["record", "parent_id", "parent_through"],
        )?;
        let [document_kind] = columns(&mut statement, "document_revisions", ["kind"])?;
        Ok(Self {
            entry,
            wire,
            context,
            document_kind,
            conversation_record,
            conversation,
            record: [entry, wire, event, record, context, head],
            parent: [parent, through],
        })
    }
}
fn inherited_coordinates(
    value: rusqlite::Result<rusqlite::types::ValueRef<'_>>,
) -> Option<(Option<u64>, Option<&str>)> {
    #[derive(serde::Deserialize)]
    struct Coordinates<'a> {
        #[serde(borrow)]
        seed: Option<&'a serde_json::value::RawValue>,
        parent_journal: Option<u64>,
    }
    let record = super::schema::record_field::<Coordinates<'_>>(value)?;
    Some((
        record.parent_journal,
        record.seed.map(serde_json::value::RawValue::get),
    ))
}

fn at_or_before(row_id: i64, frontier: &AtomicU64) -> bool {
    u64::try_from(row_id).map_or(true, |position| {
        position <= frontier.load(Ordering::Relaxed)
    })
}
impl MutationColumns {
    fn invalidates_fork(
        &self,
        row: i64,
        table: &str,
        change: &rusqlite::hooks::PreUpdateCase,
    ) -> bool {
        use rusqlite::hooks::PreUpdateCase;
        let other =
            |value| !matches!(value, Ok(rusqlite::types::ValueRef::Integer(id)) if id == row);
        match (table, change) {
            ("entries", PreUpdateCase::Insert(new)) => {
                other(new.get_new_column_value(self.conversation))
            }
            ("entries", PreUpdateCase::Delete(old)) => {
                other(old.get_old_column_value(self.conversation))
                    || !matches!(
                        old.get_old_column_value(self.entry),
                        Ok(rusqlite::types::ValueRef::Null)
                    )
            }
            (
                "entries",
                PreUpdateCase::Update {
                    old_value_accessor: old,
                    new_value_accessor: new,
                },
            ) => {
                other(old.get_old_column_value(self.conversation))
                    || other(new.get_new_column_value(self.conversation))
                    || old.get_old_row_id() != new.get_new_row_id()
                    || !matches!(
                        (old.get_old_column_value(self.entry),new.get_new_column_value(self.entry)),
                        (Ok(before),Ok(after)) if before == after
                    )
            }
            (
                "conversations",
                PreUpdateCase::Update {
                    old_value_accessor: old,
                    new_value_accessor: new,
                },
            ) => {
                old.get_old_row_id() != row
                    || new.get_new_row_id() != row
                    || self.parent.iter().any(|&column| {
                        !matches!(
                            (old.get_old_column_value(column),new.get_new_column_value(column)),
                            (Ok(before),Ok(after)) if before == after
                        )
                    })
            }
            _ => false,
        }
    }
    fn invalidates(
        &self,
        watched: &Owner,
        table: &str,
        change: &rusqlite::hooks::PreUpdateCase,
    ) -> bool {
        use rusqlite::hooks::PreUpdateCase;
        use rusqlite::types::ValueRef;
        let relevant = |value: rusqlite::Result<ValueRef<'_>>, frontier| match value {
            Ok(ValueRef::Integer(ordinal)) => at_or_before(ordinal, frontier),
            Ok(ValueRef::Null) => false,
            _ => true,
        };
        let head = |value| matches!(value, Ok(ValueRef::Integer(3)));
        let dependent_document = |value| {
            matches!(
                value,
                Ok(ValueRef::Text(b"checkpoint" | b"turn_provenance"))
            )
        };
        match (table, change) {
            ("entries", PreUpdateCase::Insert(new)) => {
                head(new.get_new_column_value(self.context))
                    || relevant(new.get_new_column_value(self.entry), &watched.frontier)
                    || relevant(
                        new.get_new_column_value(self.wire),
                        &watched.journal_frontier,
                    )
            }
            ("entries", PreUpdateCase::Delete(old)) => {
                head(old.get_old_column_value(self.context))
                    || relevant(old.get_old_column_value(self.entry), &watched.frontier)
                    || relevant(
                        old.get_old_column_value(self.wire),
                        &watched.journal_frontier,
                    )
            }
            (
                "entries",
                PreUpdateCase::Update {
                    old_value_accessor: old,
                    new_value_accessor: new,
                },
            ) => {
                (head(old.get_old_column_value(self.context))
                    || head(new.get_new_column_value(self.context))
                    || relevant(old.get_old_column_value(self.entry), &watched.frontier)
                    || relevant(new.get_new_column_value(self.entry), &watched.frontier)
                    || relevant(
                        old.get_old_column_value(self.wire),
                        &watched.journal_frontier,
                    )
                    || relevant(
                        new.get_new_column_value(self.wire),
                        &watched.journal_frontier,
                    ))
                    && self.record.iter().any(|i| {
                        match (old.get_old_column_value(*i), new.get_new_column_value(*i)) {
                            (Ok(a), Ok(b)) => a != b,
                            _ => true,
                        }
                    })
            }
            (
                "conversations",
                PreUpdateCase::Update {
                    old_value_accessor: old,
                    new_value_accessor: new,
                },
            ) => {
                let before =
                    inherited_coordinates(old.get_old_column_value(self.conversation_record));
                let after =
                    inherited_coordinates(new.get_new_column_value(self.conversation_record));
                before.is_none() || after.is_none() || before != after
            }
            ("document_revisions", PreUpdateCase::Insert(new)) => {
                matches!(
                    new.get_new_column_value(self.document_kind),
                    Ok(ValueRef::Text(b"turn_provenance"))
                )
            }
            ("document_revisions", PreUpdateCase::Delete(old)) => {
                dependent_document(old.get_old_column_value(self.document_kind))
            }
            (
                "document_revisions",
                PreUpdateCase::Update {
                    old_value_accessor: old,
                    new_value_accessor: new,
                },
            ) => {
                dependent_document(old.get_old_column_value(self.document_kind))
                    || dependent_document(new.get_new_column_value(self.document_kind))
            }
            ("conversations", PreUpdateCase::Delete(_)) | (_, PreUpdateCase::Unknown) => true,
            _ => false,
        }
    }
}
impl Owner {
    pub(super) fn new(fork: Option<i64>) -> Arc<Self> {
        let epoch = Arc::new(AtomicU64::new(0));
        Arc::new(Self {
            bodies: Arc::default(),
            id: NEXT_OWNER.fetch_add(1, Ordering::Relaxed),
            epoch,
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
    #[must_use]
    pub fn uninstalled() -> Arc<Self> {
        Self::new(None)
    }
    pub fn install(
        self: &Arc<Self>,
        connection: &Connection,
        append: Arc<super::append_validation::Owner>,
        response: Arc<super::observation_response::Owner>,
        transaction_writes: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<(), ConversationStoreError> {
        let watched = Arc::clone(self);
        let columns = MutationColumns::read(connection)?;
        connection
            .preupdate_hook(Some(
                move |_: rusqlite::hooks::Action,
                      db: &str,
                      table: &str,
                      change: &rusqlite::hooks::PreUpdateCase| {
                    if db != "main" {
                        return;
                    }
                    transaction_writes.store(true, Ordering::Release);
                    // One SQLite hook dispatches to independent proof owners.
                    append.observe(table, change);
                    response.observe(table, change);
                    let invalidates = columns.invalidates(&watched, table, change)
                        || watched
                            .fork
                            .is_some_and(|row| columns.invalidates_fork(row, table, change));
                    if invalidates {
                        watched.invalidate();
                    }
                },
            ))
            .map_err(|error| storage(format!("install history observer: {error}")))?;
        Ok(())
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
            connection
                .query_row_cached("PRAGMA main.data_version", [], |r| r.get::<_, u64>(0))
                .map_err(|e| storage(e.to_string()))?,
            connection
                .query_row_cached("PRAGMA main.schema_version", [], |r| r.get::<_, u64>(0))
                .map_err(|e| storage(e.to_string()))?,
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

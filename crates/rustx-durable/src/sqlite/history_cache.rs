//! Connection-local validation of cached projected history.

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
    pub history: Mutex<Option<(u64, crate::projection::HistoricalModelInput)>>,
}
struct MutationColumns {
    entry: i32,
    wire: i32,
    record: Vec<i32>,
    document_kind: i32,
    context: i32,
    conversation_record: i32,
}
impl MutationColumns {
    fn read(connection: &Connection) -> Self {
        // Preupdate accessors accept logical schema ordinals, including virtual
        // generated columns. table_info omits and renumbers those columns;
        // table_xinfo preserves the ordinals SQLite converts to stored fields.
        let columns = |table: &str, keep: fn(&str) -> bool| {
            connection
                .prepare(&format!("PRAGMA table_xinfo({table})"))
                .expect("native dependency schema")
                .query_map([], |row| {
                    Ok((row.get::<_, i32>(0)?, row.get::<_, String>(1)?))
                })
                .expect("native dependency columns")
                .filter_map(|row| {
                    let (index, name) = row.expect("native dependency column");
                    keep(&name).then_some(index)
                })
                .collect::<Vec<_>>()
        };
        Self {
            entry: columns("entries", |name| name == "message_ordinal")[0],
            wire: columns("entries", |name| name == "wire_sequence")[0],
            record: columns("entries", |name| {
                matches!(
                    name,
                    "message_ordinal"
                        | "wire_sequence"
                        | "event_id"
                        | "record"
                        | "context"
                        | "head"
                )
            }),
            document_kind: columns("document_revisions", |name| name == "kind")[0],
            context: columns("entries", |name| name == "context")[0],
            conversation_record: columns("conversations", |name| name == "record")[0],
        }
    }
}
fn at_or_before(row_id: i64, frontier: &AtomicU64) -> bool {
    u64::try_from(row_id).map_or(true, |position| {
        position <= frontier.load(Ordering::Relaxed)
    })
}
impl MutationColumns {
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
        let checkpoint = |value| matches!(value, Ok(ValueRef::Text(b"checkpoint")));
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
                #[derive(serde::Deserialize)]
                struct Seed<'a> {
                    #[serde(borrow)]
                    seed: Option<&'a serde_json::value::RawValue>,
                }
                let seed = |value| {
                    super::schema::record_field::<Seed<'_>>(value)
                        .map(|record| record.seed.map(serde_json::value::RawValue::get))
                };
                let before = seed(old.get_old_column_value(self.conversation_record));
                let after = seed(new.get_new_column_value(self.conversation_record));
                before.is_none() || after.is_none() || before != after
            }
            ("document_revisions", PreUpdateCase::Delete(old)) => {
                checkpoint(old.get_old_column_value(self.document_kind))
            }
            (
                "document_revisions",
                PreUpdateCase::Update {
                    old_value_accessor: old,
                    new_value_accessor: new,
                },
            ) => {
                checkpoint(old.get_old_column_value(self.document_kind))
                    || checkpoint(new.get_new_column_value(self.document_kind))
            }
            ("conversations", PreUpdateCase::Delete(_)) | (_, PreUpdateCase::Unknown) => true,
            _ => false,
        }
    }
}
impl Owner {
    fn new() -> Arc<Self> {
        let epoch = Arc::new(AtomicU64::new(0));
        Arc::new(Self {
            bodies: Arc::default(),
            id: NEXT_OWNER.fetch_add(1, Ordering::Relaxed),
            epoch,
            frontier: AtomicU64::new(0),
            journal_frontier: AtomicU64::new(0),
            versions: Mutex::new(None),
            history: Mutex::new(None),
        })
    }
    #[must_use]
    pub fn uninstalled() -> Arc<Self> {
        Self::new()
    }
    pub fn install(
        connection: &Connection,
        append: Arc<super::append_validation::Owner>,
        response: Arc<super::observation_response::Owner>,
        transaction_writes: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<Arc<Self>, ConversationStoreError> {
        let owner = Self::new();
        let watched = owner.clone();
        let columns = MutationColumns::read(connection);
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
                    let invalidates = columns.invalidates(&watched, table, change);
                    if invalidates {
                        watched.invalidate();
                    }
                },
            ))
            .map_err(|error| storage(format!("install history observer: {error}")))?;
        Ok(owner)
    }
    pub(super) fn invalidate(&self) {
        let _ = self
            .epoch
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1));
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

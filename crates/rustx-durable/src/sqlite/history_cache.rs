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
    canonical: Vec<i32>,
    journal: Vec<i32>,
    activation: Vec<i32>,
    bootstrap: Vec<i32>,
}
impl MutationColumns {
    fn read(connection: &Connection) -> Self {
        // Preupdate accessors accept logical schema ordinals, including virtual
        // generated columns. table_info omits and renumbers those columns;
        // table_xinfo preserves the ordinals SQLite converts to stored fields.
        let columns = |table: &str| {
            connection
                .prepare(&format!("PRAGMA table_xinfo({table})"))
                .expect("native dependency schema")
                .query_map([], |row| {
                    Ok((row.get::<_, i32>(0)?, row.get::<_, String>(1)?))
                })
                .expect("native dependency columns")
                .filter_map(|row| {
                    let (index, name) = row.expect("native dependency column");
                    let native = match table {
                        "entries" => {
                            matches!(name.as_str(), "message_ordinal" | "record")
                        }
                        "events" => matches!(name.as_str(), "sequence" | "event_id" | "event_json"),
                        _ => !name.starts_with("observation_"),
                    };
                    native.then_some(index)
                })
                .collect::<Vec<_>>()
        };
        let canonical = columns("entries");
        assert_eq!(canonical.len(), 2);
        Self {
            canonical,
            journal: columns("events"),
            activation: columns("projection_activations"),
            bootstrap: columns("bootstrap_identity"),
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
        match (table, change) {
            ("events", PreUpdateCase::Insert(new)) => {
                at_or_before(new.get_new_row_id(), &watched.journal_frontier)
            }
            (
                "events",
                PreUpdateCase::Update {
                    old_value_accessor: old,
                    new_value_accessor: new,
                },
            ) => self.journal.iter().any(|i| {
                match (old.get_old_column_value(*i), new.get_new_column_value(*i)) {
                    (Ok(a), Ok(b)) => a != b,
                    _ => true,
                }
            }),
            ("entries", PreUpdateCase::Insert(new)) => {
                match new.get_new_column_value(self.canonical[1]) {
                    Ok(rusqlite::types::ValueRef::Integer(ordinal)) => {
                        at_or_before(ordinal, &watched.frontier)
                    }
                    Ok(rusqlite::types::ValueRef::Null) => false,
                    _ => true,
                }
            }
            ("entries", PreUpdateCase::Delete(old)) => {
                match old.get_old_column_value(self.canonical[1]) {
                    Ok(rusqlite::types::ValueRef::Integer(ordinal)) => {
                        at_or_before(ordinal, &watched.frontier)
                    }
                    Ok(rusqlite::types::ValueRef::Null) => false,
                    _ => true,
                }
            }
            (
                "entries",
                PreUpdateCase::Update {
                    old_value_accessor: old,
                    new_value_accessor: new,
                },
            ) => self.canonical.iter().any(|i| {
                match (old.get_old_column_value(*i), new.get_new_column_value(*i)) {
                    (Ok(a), Ok(b)) => a != b,
                    _ => true,
                }
            }),
            (
                "projection_activations" | "bootstrap_identity",
                PreUpdateCase::Update {
                    old_value_accessor: old,
                    new_value_accessor: new,
                },
            ) => {
                let columns = if table == "projection_activations" {
                    &self.activation
                } else {
                    &self.bootstrap
                };
                columns.iter().any(|i| {
                    match (old.get_old_column_value(*i), new.get_new_column_value(*i)) {
                        (Ok(a), Ok(b)) => a != b,
                        _ => true,
                    }
                })
            }
            ("projection_head" | "projection_checkpoints", PreUpdateCase::Insert(_)) => {
                table == "projection_head"
            }
            (
                "events" | "projection_activations" | "bootstrap_identity",
                PreUpdateCase::Delete(_),
            )
            | ("projection_head" | "projection_checkpoints", _)
            | (_, PreUpdateCase::Unknown) => true,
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
        statistics: Arc<super::observation_statistics::FoldCache>,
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
                    statistics.observe(table, change);
                    let invalidates = columns.invalidates(&watched, table, change);
                    if invalidates {
                        watched.invalidate();
                    }
                },
            ))
            .map_err(|error| storage(format!("install history observer: {error}")))?;
        Ok(owner)
    }
    fn invalidate(&self) {
        let _ = self
            .epoch
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1));
    }
    pub fn capture(&self, connection: &Connection) -> Result<u64, ConversationStoreError> {
        // The caller's native read/write transaction must own its SQLite snapshot
        // before sampling the external-connection invalidation token. In WAL,
        // data_version follows the pinned read snapshot; a concurrent commit is
        // observed after that transaction ends, at the next snapshot capture.
        connection
            .query_row_cached("SELECT rootpage FROM sqlite_schema LIMIT 1", [], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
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

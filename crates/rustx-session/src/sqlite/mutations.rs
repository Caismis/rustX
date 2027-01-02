use super::{Arc, AtomicU64, Connection, Ordering, StoreError, Transaction, storage};
use rusqlite::{hooks::PreUpdateCase, types::ValueRef};

pub(super) struct Columns {
    identity: [i32; 8],
    context: i32,
    document_kind: i32,
    parent: [i32; 2],
}

impl Columns {
    pub(super) fn read(connection: &Transaction<'_>) -> Result<Self, StoreError> {
        // SQLite preupdate hooks use logical column numbers. table_xinfo counts
        // virtual columns in that numbering. table_info omits them.
        fn columns<const N: usize>(
            statement: &mut rusqlite::Statement<'_>,
            table: &str,
            names: [&str; N],
        ) -> Result<[i32; N], StoreError> {
            let mut ids = [-1; N];
            let mut rows = statement
                .query([table])
                .map_err(|error| super::sqlite_error(&error, "read mutation columns"))?;
            while let Some(row) = rows
                .next()
                .map_err(|error| super::sqlite_error(&error, "read mutation column"))?
            {
                let name: String = row.get(0).map_err(|error| storage(error.to_string()))?;
                if let Some(index) = names.iter().position(|&key| key == name) {
                    ids[index] = row.get(1).map_err(|error| storage(error.to_string()))?;
                }
            }
            if let Some(index) = ids.iter().position(|&id| id < 0) {
                return Err(storage(format!(
                    "missing mutation column {table}.{}",
                    names[index]
                )));
            }
            Ok(ids)
        }
        let mut statement = connection
            .prepare("SELECT name,cid FROM pragma_table_xinfo(?1,'main')")
            .map_err(|error| super::sqlite_error(&error, "prepare mutation dependencies"))?;
        let identity = columns(
            &mut statement,
            "entries",
            [
                "message_ordinal",
                "context",
                "wire_sequence",
                "event_id",
                "record",
                "head",
                "conversation_id",
                "id",
            ],
        )?;
        let [parent, through] = columns(
            &mut statement,
            "conversations",
            ["parent_id", "parent_through"],
        )?;
        let [document_kind] = columns(&mut statement, "documents", ["kind"])?;
        Ok(Self {
            identity,
            context: identity[1],
            document_kind,
            parent: [parent, through],
        })
    }

    pub(super) fn install(
        self,
        connection: &Connection,
        lease: Arc<AtomicU64>,
        revised: Arc<AtomicU64>,
    ) -> Result<(), StoreError> {
        connection
            .preupdate_hook(Some(
                move |_: rusqlite::hooks::Action, db: &str, table: &str, change: &PreUpdateCase| {
                    if db != "main" {
                        return;
                    }
                    let invalidated = match (table, change) {
                        ("entries", PreUpdateCase::Insert(row)) => row
                            .get_new_column_value(self.context)
                            .map_or(true, |context| context == ValueRef::Integer(3)),
                        ("checkpoint_pages", _) => true,
                        (_, PreUpdateCase::Insert(_)) => false,
                        ("entries", _) => {
                            self.identity.iter().any(|column| changed(change, *column))
                        }
                        ("documents", _) => either(change, self.document_kind, |value| {
                            matches!(
                                value,
                                ValueRef::Text(
                                    b"checkpoint"
                                        | b"turn_provenance"
                                        | b"system-prompt"
                                        | b"tool-catalog"
                                )
                            )
                        }),
                        ("conversations", _) => {
                            self.parent.iter().any(|column| changed(change, *column))
                        }
                        _ => false,
                    };
                    if invalidated {
                        revised.store(lease.load(Ordering::Relaxed), Ordering::Release);
                    }
                },
            ))
            .map_err(|error| storage(format!("install mutation observer: {error}")))
    }
}

fn changed(change: &PreUpdateCase, column: i32) -> bool {
    let PreUpdateCase::Update {
        old_value_accessor: old,
        new_value_accessor: new,
    } = change
    else {
        return true;
    };
    match (
        old.get_old_column_value(column),
        new.get_new_column_value(column),
    ) {
        (Ok(before), Ok(after)) => before != after,
        _ => true,
    }
}

fn either(change: &PreUpdateCase, column: i32, test: impl Fn(ValueRef<'_>) -> bool) -> bool {
    match change {
        PreUpdateCase::Insert(new) => new.get_new_column_value(column).map_or(true, test),
        PreUpdateCase::Delete(old) => old.get_old_column_value(column).map_or(true, test),
        PreUpdateCase::Update {
            old_value_accessor: old,
            new_value_accessor: new,
        } => {
            old.get_old_column_value(column).map_or(true, &test)
                || new.get_new_column_value(column).map_or(true, test)
        }
        PreUpdateCase::Unknown => true,
    }
}

use super::{
    Arc, AtomicU64, Connection, ConversationStoreError, Ordering, Transaction, append_validation,
    history_cache, observation_response, storage,
};
use rusqlite::{hooks::PreUpdateCase, types::ValueRef};
use std::sync::atomic::AtomicBool;

pub(super) struct Columns {
    pub ordinal: i32,
    pub wire: i32,
    pub id: i32,
    pub assistant_ledger: i32,
    pub position: i32,
    message_id: i32,
    event: i32,
    record: i32,
    head: i32,
    document_kind: i32,
    context: i32,
    conversation_record: i32,
    conversation: i32,
    parent: [i32; 2],
}

impl Columns {
    pub(super) fn read(connection: &Transaction<'_>) -> Result<Self, ConversationStoreError> {
        // SQLite preupdate hooks use logical column numbers. table_xinfo counts
        // virtual columns in that numbering. table_info omits them.
        fn columns<const N: usize>(
            statement: &mut rusqlite::Statement<'_>,
            table: &str,
            names: [&str; N],
        ) -> Result<[i32; N], ConversationStoreError> {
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
        let [
            ordinal,
            wire,
            event,
            record,
            context,
            head,
            conversation,
            id,
            assistant_ledger,
            message_id,
        ] = columns(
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
                "id",
                "observation_assistant_ledger",
                "message_id",
            ],
        )?;
        let [conversation_record, parent, through] = columns(
            &mut statement,
            "conversations",
            ["record", "parent_id", "parent_through"],
        )?;
        let [document_kind, position] =
            columns(&mut statement, "document_revisions", ["kind", "position"])?;
        Ok(Self {
            ordinal,
            wire,
            context,
            document_kind,
            conversation_record,
            conversation,
            id,
            assistant_ledger,
            position,
            message_id,
            event,
            record,
            head,
            parent: [parent, through],
        })
    }

    pub(super) fn install(
        self,
        connection: &Connection,
        history: Arc<history_cache::Owner>,
        append: Arc<append_validation::Owner>,
        response: Arc<observation_response::Owner>,
        transaction_writes: Arc<AtomicBool>,
    ) -> Result<(), ConversationStoreError> {
        connection
            .preupdate_hook(Some(
                move |_: rusqlite::hooks::Action, db: &str, table: &str, change: &PreUpdateCase| {
                    if db != "main" {
                        return;
                    }
                    transaction_writes.store(true, Ordering::Release);
                    response.observe(table, change, &self);
                    if matches!(change, PreUpdateCase::Unknown) {
                        history.invalidate();
                        append.invalidate_change(table, change);
                        return;
                    }
                    match table {
                        "entries" => {
                            if self.changes_identity(change) {
                                append.invalidate_change(table, change);
                            }
                            if self.changes_history(&history, change) {
                                history.invalidate();
                            }
                        }
                        "conversations" => self.observe_conversation(&history, &append, change),
                        "document_revisions"
                            if either(change, self.document_kind, |value| {
                                matches!(value, ValueRef::Text(b"turn_provenance"))
                                    || (!matches!(change, PreUpdateCase::Insert(_))
                                        && matches!(value, ValueRef::Text(b"checkpoint")))
                            }) =>
                        {
                            history.invalidate();
                        }
                        _ => {}
                    }
                },
            ))
            .map_err(|error| storage(format!("install mutation observer: {error}")))
    }

    fn changes_identity(&self, change: &PreUpdateCase) -> bool {
        match change {
            PreUpdateCase::Insert(new) => [self.message_id, self.ordinal]
                .into_iter()
                .any(|column| !matches!(new.get_new_column_value(column), Ok(ValueRef::Null))),
            PreUpdateCase::Update { .. } => {
                changed(change, self.message_id) || changed(change, self.ordinal)
            }
            _ => true,
        }
    }

    fn changes_history(&self, history: &history_cache::Owner, change: &PreUpdateCase) -> bool {
        if let Some(row) = history.fork {
            if either(
                change,
                self.conversation,
                |value| !matches!(value, ValueRef::Integer(id) if id == row),
            ) {
                return true;
            }
            match change {
                PreUpdateCase::Delete(old)
                    if !matches!(old.get_old_column_value(self.ordinal), Ok(ValueRef::Null)) =>
                {
                    return true;
                }
                PreUpdateCase::Update {
                    old_value_accessor: old,
                    new_value_accessor: new,
                } if old.get_old_row_id() != new.get_new_row_id()
                    || changed(change, self.ordinal) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        (either(change, self.context, |value| {
            matches!(value, ValueRef::Integer(3))
        }) || touches(change, self.ordinal, &history.frontier)
            || touches(change, self.wire, &history.journal_frontier))
            && [
                self.ordinal,
                self.wire,
                self.event,
                self.record,
                self.context,
                self.head,
            ]
            .into_iter()
            .any(|column| changed(change, column))
    }

    fn observe_conversation(
        &self,
        history: &history_cache::Owner,
        append: &append_validation::Owner,
        change: &PreUpdateCase,
    ) {
        let PreUpdateCase::Update {
            old_value_accessor: old,
            new_value_accessor: new,
        } = change
        else {
            append.invalidate_change("conversations", change);
            if matches!(change, PreUpdateCase::Delete(_)) {
                history.invalidate();
            }
            return;
        };
        let (Some(before), Some(after)) = (
            Coordinates::read(old.get_old_column_value(self.conversation_record)),
            Coordinates::read(new.get_new_column_value(self.conversation_record)),
        ) else {
            append.invalidate_change("conversations", change);
            history.invalidate();
            return;
        };
        if before.surface_revision != after.surface_revision
            || before.surface_generation != after.surface_generation
        {
            append.invalidate_change("conversations", change);
        }
        if before.parent_journal != after.parent_journal
            || before.seed.map(serde_json::value::RawValue::get)
                != after.seed.map(serde_json::value::RawValue::get)
            || history.fork.is_some_and(|row| {
                old.get_old_row_id() != row
                    || new.get_new_row_id() != row
                    || self
                        .parent
                        .into_iter()
                        .any(|column| changed(change, column))
            })
        {
            history.invalidate();
        }
    }
}

#[derive(serde::Deserialize)]
struct Coordinates<'a> {
    #[serde(borrow)]
    seed: Option<&'a serde_json::value::RawValue>,
    parent_journal: Option<u64>,
    surface_revision: Option<i64>,
    surface_generation: Option<i64>,
}

impl<'a> Coordinates<'a> {
    fn read(value: rusqlite::Result<ValueRef<'a>>) -> Option<Self> {
        let ValueRef::Text(json) = value.ok()? else {
            return None;
        };
        serde_json::from_slice(json).ok()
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

pub(super) fn touches(change: &PreUpdateCase, column: i32, frontier: &AtomicU64) -> bool {
    either(change, column, |value| match value {
        ValueRef::Null => false,
        ValueRef::Integer(value) => u64::try_from(value).map_or(true, |position| {
            position <= frontier.load(Ordering::Relaxed)
        }),
        _ => true,
    })
}

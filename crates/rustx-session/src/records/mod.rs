//! SQLite schema and operations shared across session domains.

pub mod documents;
pub mod sql;
pub mod tasks;

use crate::StoreError;

/// Map a SQLite failure to the store error, preserving a typed interrupt.
pub(crate) fn sql_error(context: &str, error: &rusqlite::Error) -> StoreError {
    crate::sqlite::sqlite_error(error, format!("{context}: {error}"))
}

pub(crate) fn encode(value: &impl serde::Serialize, name: &str) -> Result<String, StoreError> {
    serde_json::to_string(value)
        .map_err(|error| StoreError::Storage(format!("serialize {name}: {error}")))
}

//! pi durable's generic record families, created inside the per-conversation
//! file until one file per Session lands.
//!
//! Six tables carry every domain: `conversations`, `entries`, `submissions`,
//! `tasks`, `documents` and `document_revisions`. A domain slice moves its
//! writers and readers onto these tables and deletes its own tables in the
//! same commit; nothing here knows a domain.
//!
//! Every function takes `&rusqlite::Connection`, so a caller inside a
//! `Transaction` (which derefs to `Connection`) writes records atomically with
//! its own rows.

pub mod documents;
pub mod entries;
pub mod sql;
pub mod submissions;
pub mod tasks;

use crate::ConversationStoreError;

/// Map a SQLite failure to the store error, preserving a typed interrupt.
pub(crate) fn sql_error(context: &str, error: &rusqlite::Error) -> ConversationStoreError {
    crate::sqlite::sqlite_error(error, format!("{context}: {error}"))
}

/// Encode one record body. Records are stored as JSON text and validated by
/// the `json_valid` constraint of their table.
pub(crate) fn encode(
    value: &impl serde::Serialize,
    name: &str,
) -> Result<String, ConversationStoreError> {
    serde_json::to_string(value)
        .map_err(|error| ConversationStoreError::Storage(format!("serialize {name}: {error}")))
}

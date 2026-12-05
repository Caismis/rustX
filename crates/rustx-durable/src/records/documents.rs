//! `documents` and `document_revisions`: content owned by a scope and kind.
//!
//! Two histories exist. A **latest-history** document keeps only its newest
//! revision: storing a base deletes every earlier revision, so a read is one
//! row. A **rewindable** document keeps its revisions, each tagged with the
//! `position` at which it was stored, so a fork can copy it "as of through".

use super::sql_error;
use crate::ConversationStoreError;
use rusqlite::OptionalExtension as _;

pub const BASE: &str = "base";
pub const APPEND: &str = "append";

/// The stored value of one document key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentValue {
    /// The newest stored revision.
    pub revision: u64,
    /// The newest revision's content, a JSON value.
    pub content: String,
    /// Appended suffixes in revision order, oldest first. The owning kind
    /// folds them onto the base; this module never invents a merge.
    pub appends: Vec<String>,
}

/// Store `content` as the whole value of one latest-history document, deleting
/// its earlier revisions, and return the document's new revision.
pub fn put_document_base(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
    content: &str,
) -> Result<u64, ConversationStoreError> {
    put_latest_base(connection, scope, kind, key, None, content)
}

/// Store `content` as the whole value of one latest-history document, deleting
/// its earlier revisions, and tag it with the `position` at which it became the
/// document's value. An as-of read before that position sees no value, exactly
/// as a singleton row admitted at that position does.
pub fn put_document_base_at(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
    position: u64,
    content: &str,
) -> Result<u64, ConversationStoreError> {
    put_latest_base(connection, scope, kind, key, Some(position), content)
}

/// Store `content` as the first revision of one document that must not exist
/// yet. A second base under the same key is an error, so a frozen value can
/// never be replaced.
pub fn create_document_base(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
    content: &str,
) -> Result<u64, ConversationStoreError> {
    connection
        .execute(
            "INSERT INTO documents(scope, kind, key, revision, retired) VALUES(?1, ?2, ?3, 1, 0)",
            rusqlite::params![scope, kind, key],
        )
        .map_err(|error| sql_error("create document", &error))?;
    store_revision(connection, scope, kind, key, 1, BASE, None, content)?;
    Ok(1)
}

fn put_latest_base(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
    position: Option<u64>,
    content: &str,
) -> Result<u64, ConversationStoreError> {
    let revision = advance_revision(connection, scope, kind, key)?;
    connection
        .execute(
            "DELETE FROM document_revisions WHERE scope = ?1 AND kind = ?2 AND key = ?3",
            rusqlite::params![scope, kind, key],
        )
        .map_err(|error| sql_error("clear document revisions", &error))?;
    store_revision(
        connection, scope, kind, key, revision, BASE, position, content,
    )?;
    Ok(revision)
}

/// Store `content` as a new revision of one rewindable document, keeping every
/// earlier revision, and return the new revision. `position` is the entry
/// position at which this revision became the document's value.
pub fn put_rewindable_base(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
    position: u64,
    content: &str,
) -> Result<u64, ConversationStoreError> {
    let revision = advance_revision(connection, scope, kind, key)?;
    store_revision(
        connection,
        scope,
        kind,
        key,
        revision,
        BASE,
        Some(position),
        content,
    )?;
    Ok(revision)
}

/// Append one suffix revision to a document. Appending to a missing or retired
/// document is an error: a suffix has no base to extend.
pub fn append_document_revision(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
    content: &str,
) -> Result<u64, ConversationStoreError> {
    if live_revision(connection, scope, kind, key)?.is_none() {
        return Err(ConversationStoreError::InvalidReference(
            "document append has no stored base".into(),
        ));
    }
    let appended = advance_revision(connection, scope, kind, key)?;
    store_revision(
        connection, scope, kind, key, appended, APPEND, None, content,
    )?;
    Ok(appended)
}

/// Retire a document and drop its revisions. A retired key reads as absent and
/// keeps its revision counter, so a later base never reuses a revision.
pub fn retire_document(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
) -> Result<(), ConversationStoreError> {
    connection
        .execute(
            "DELETE FROM document_revisions WHERE scope = ?1 AND kind = ?2 AND key = ?3",
            rusqlite::params![scope, kind, key],
        )
        .map_err(|error| sql_error("clear retired document revisions", &error))?;
    connection
        .execute(
            "UPDATE documents SET revision = revision + 1, retired = 1
             WHERE scope = ?1 AND kind = ?2 AND key = ?3",
            rusqlite::params![scope, kind, key],
        )
        .map_err(|error| sql_error("retire document", &error))?;
    Ok(())
}

/// Read the newest value of one document, or `None` when it is absent or retired.
pub fn read_document(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
) -> Result<Option<DocumentValue>, ConversationStoreError> {
    let Some(revision) = live_revision(connection, scope, kind, key)? else {
        return Ok(None);
    };
    let mut statement = connection
        .prepare_cached(
            "SELECT form, content FROM document_revisions
             WHERE scope = ?1 AND kind = ?2 AND key = ?3 ORDER BY revision",
        )
        .map_err(|error| sql_error("prepare document read", &error))?;
    let rows = statement
        .query_map(rusqlite::params![scope, kind, key], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| sql_error("read document", &error))?;
    let mut base = None;
    let mut appends = Vec::new();
    for row in rows {
        let (form, content) = row.map_err(|error| sql_error("read document row", &error))?;
        if form == BASE {
            base = Some(content);
        } else {
            appends.push(content);
        }
    }
    let content = base
        .ok_or_else(|| ConversationStoreError::Storage("document has no base revision".into()))?;
    Ok(Some(DocumentValue {
        revision,
        content,
        appends,
    }))
}

/// Read the `position` at which the newest base revision of one document
/// became its value, or `None` when the document is absent, retired, or has no
/// positioned base.
pub fn read_document_position(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
) -> Result<Option<u64>, ConversationStoreError> {
    let Some(revision) = live_revision(connection, scope, kind, key)? else {
        return Ok(None);
    };
    connection
        .query_row(
            "SELECT position FROM document_revisions
             WHERE scope = ?1 AND kind = ?2 AND key = ?3 AND revision = ?4 AND form = 'base'",
            rusqlite::params![scope, kind, key, to_i64(revision)?],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()
        .map_err(|error| sql_error("read document position", &error))?
        .flatten()
        .map(to_u64)
        .transpose()
}

/// Read one exact revision of a rewindable document, or `None` when that
/// revision was never stored or was deleted by a later base.
pub fn read_document_revision(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
    revision: u64,
) -> Result<Option<String>, ConversationStoreError> {
    connection
        .query_row(
            "SELECT content FROM document_revisions
             WHERE scope = ?1 AND kind = ?2 AND key = ?3 AND revision = ?4",
            rusqlite::params![scope, kind, key, to_i64(revision)?],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sql_error("read document revision", &error))
}

/// Read the newest base revision stored at or before `through`, for a fork that
/// copies a rewindable document as of one position, and for a latest-history
/// document whose single revision records its admission position. A
/// latest-history document reads as absent before that position.
pub fn read_document_through(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
    through: u64,
) -> Result<Option<String>, ConversationStoreError> {
    connection
        .query_row(
            "SELECT content FROM document_revisions
             WHERE scope = ?1 AND kind = ?2 AND key = ?3 AND form = 'base' AND position <= ?4
             ORDER BY revision DESC LIMIT 1",
            rusqlite::params![scope, kind, key, to_i64(through)?],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sql_error("read document through position", &error))
}

/// Create or advance the document row and return its new revision. Storing a
/// base un-retires the key.
fn advance_revision(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
) -> Result<u64, ConversationStoreError> {
    let revision: i64 = connection
        .query_row(
            "INSERT INTO documents(scope, kind, key, revision, retired) VALUES(?1, ?2, ?3, 1, 0)
             ON CONFLICT(scope, kind, key) DO UPDATE SET revision = documents.revision + 1, retired = 0
             RETURNING revision",
            rusqlite::params![scope, kind, key],
            |row| row.get::<_, i64>(0),
        )
        .map_err(|error| sql_error("advance document revision", &error))?;
    to_u64(revision)
}

/// The newest revision of a live document, or `None` when it is absent or retired.
fn live_revision(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
) -> Result<Option<u64>, ConversationStoreError> {
    connection
        .query_row(
            "SELECT revision FROM documents
             WHERE scope = ?1 AND kind = ?2 AND key = ?3 AND retired = 0",
            rusqlite::params![scope, kind, key],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(|error| sql_error("read document head", &error))?
        .map(to_u64)
        .transpose()
}

#[expect(
    clippy::too_many_arguments,
    reason = "one column per document revision field"
)]
fn store_revision(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
    revision: u64,
    form: &str,
    position: Option<u64>,
    content: &str,
) -> Result<(), ConversationStoreError> {
    connection
        .execute(
            "INSERT INTO document_revisions(scope, kind, key, revision, form, position, content)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                scope,
                kind,
                key,
                to_i64(revision)?,
                form,
                position.map(to_i64).transpose()?,
                content
            ],
        )
        .map_err(|error| sql_error("store document revision", &error))?;
    Ok(())
}

fn to_i64(value: u64) -> Result<i64, ConversationStoreError> {
    i64::try_from(value)
        .map_err(|_| ConversationStoreError::Storage("durable integer identity exhausted".into()))
}

fn to_u64(value: i64) -> Result<u64, ConversationStoreError> {
    u64::try_from(value)
        .map_err(|_| ConversationStoreError::Storage("negative durable revision".into()))
}

#[cfg(test)]
mod tests {
    use super::{
        append_document_revision, create_document_base, put_document_base, put_document_base_at,
        put_rewindable_base, read_document, read_document_position, read_document_revision,
        read_document_through, retire_document,
    };
    use crate::sqlite::SqliteConversationStore;
    use rustx_types::runtime::identity::ConversationId;

    #[test]
    fn a_base_replaces_earlier_revisions_and_appends_extend_it() {
        let store = SqliteConversationStore::in_memory(ConversationId::generate()).expect("store");
        let connection = store.lock().expect("lock");
        assert_eq!(
            put_document_base(&connection, "conv", "goal", "", "{\"v\":1}").expect("base"),
            1
        );
        assert_eq!(
            append_document_revision(&connection, "conv", "goal", "", "{\"v\":2}").expect("append"),
            2
        );
        let value = read_document(&connection, "conv", "goal", "")
            .expect("read")
            .expect("present");
        assert_eq!(value.revision, 2);
        assert_eq!(value.content, "{\"v\":1}");
        assert_eq!(value.appends, ["{\"v\":2}"]);

        // A latest-history base deletes every earlier revision.
        assert_eq!(
            put_document_base(&connection, "conv", "goal", "", "{\"v\":3}").expect("rebase"),
            3
        );
        let value = read_document(&connection, "conv", "goal", "")
            .expect("read")
            .expect("present");
        assert_eq!(value.revision, 3);
        assert_eq!(value.content, "{\"v\":3}");
        assert_eq!(value.appends, Vec::<String>::new());
        assert_eq!(
            read_document_revision(&connection, "conv", "goal", "", 1).expect("old revision"),
            None
        );
    }

    #[test]
    fn retirement_reads_as_absent_and_an_append_needs_a_base() {
        let store = SqliteConversationStore::in_memory(ConversationId::generate()).expect("store");
        let connection = store.lock().expect("lock");
        assert!(
            append_document_revision(&connection, "conv", "authority", "agent-1", "{}").is_err()
        );
        put_document_base(&connection, "conv", "authority", "agent-1", "{}").expect("base");
        retire_document(&connection, "conv", "authority", "agent-1").expect("retire");
        assert_eq!(
            read_document(&connection, "conv", "authority", "agent-1").expect("read"),
            None
        );
        assert!(
            append_document_revision(&connection, "conv", "authority", "agent-1", "{}").is_err()
        );
        // A retired key can be stored again; its revision keeps advancing.
        assert_eq!(
            put_document_base(&connection, "conv", "authority", "agent-1", "{}").expect("recreate"),
            3
        );
        assert_eq!(
            read_document(&connection, "conv", "authority", "agent-1")
                .expect("read")
                .expect("present")
                .revision,
            3
        );
        // Retiring an absent key is a no-op, not a new row.
        retire_document(&connection, "conv", "authority", "agent-2").expect("absent retire");
        assert_eq!(
            read_document(&connection, "conv", "authority", "agent-2").expect("read"),
            None
        );
    }

    #[test]
    fn an_admitted_base_reads_as_absent_before_its_position_and_a_frozen_key_is_write_once() {
        let store = SqliteConversationStore::in_memory(ConversationId::generate()).expect("store");
        let connection = store.lock().expect("lock");
        put_document_base_at(&connection, "conv", "goal", "", 7, "{\"v\":1}").expect("base");
        assert_eq!(
            read_document_position(&connection, "conv", "goal", "").expect("position"),
            Some(7)
        );
        assert_eq!(
            read_document_position(&connection, "conv", "goal", "absent").expect("absent"),
            None
        );
        assert_eq!(
            read_document_through(&connection, "conv", "goal", "", 6).expect("before"),
            None
        );
        assert_eq!(
            read_document_through(&connection, "conv", "goal", "", 7).expect("at"),
            Some("{\"v\":1}".to_owned())
        );
        // A later base replaces the earlier revision, so its own position rules.
        put_document_base_at(&connection, "conv", "goal", "", 9, "{\"v\":2}").expect("rebase");
        assert_eq!(
            read_document_through(&connection, "conv", "goal", "", 8).expect("between"),
            None
        );
        assert_eq!(
            read_document_through(&connection, "conv", "goal", "", 9).expect("at"),
            Some("{\"v\":2}".to_owned())
        );

        assert_eq!(
            create_document_base(&connection, "conv", "authority", "agent-1", "{}")
                .expect("create"),
            1
        );
        assert!(
            create_document_base(&connection, "conv", "authority", "agent-1", "{\"other\":1}")
                .is_err()
        );
        assert_eq!(
            read_document(&connection, "conv", "authority", "agent-1")
                .expect("read")
                .expect("present")
                .content,
            "{}"
        );
    }

    #[test]
    fn rewindable_revisions_are_readable_as_of_one_position() {
        let store = SqliteConversationStore::in_memory(ConversationId::generate()).expect("store");
        let connection = store.lock().expect("lock");
        put_rewindable_base(
            &connection,
            "conv",
            "workflow-definition",
            "digest",
            4,
            "{\"r\":1}",
        )
        .expect("first");
        put_rewindable_base(
            &connection,
            "conv",
            "workflow-definition",
            "digest",
            9,
            "{\"r\":2}",
        )
        .expect("second");
        assert_eq!(
            read_document_through(&connection, "conv", "workflow-definition", "digest", 5)
                .expect("through 5"),
            Some("{\"r\":1}".to_owned())
        );
        assert_eq!(
            read_document_through(&connection, "conv", "workflow-definition", "digest", 9)
                .expect("through 9"),
            Some("{\"r\":2}".to_owned())
        );
        assert_eq!(
            read_document_through(&connection, "conv", "workflow-definition", "digest", 3)
                .expect("through 3"),
            None
        );
        assert_eq!(
            read_document_revision(&connection, "conv", "workflow-definition", "digest", 1)
                .expect("revision 1"),
            Some("{\"r\":1}".to_owned())
        );
    }
}

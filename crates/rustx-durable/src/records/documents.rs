//! `documents` and `document_revisions`: content owned by a scope and kind.
//!
//! A **current-only** document keeps one fixed base slot plus any appended
//! suffixes: storing a base replaces that slot in place, so a replacement is
//! one row mutation and a read is one row. Every mutation is multi-statement,
//! so every mutator takes `&Transaction` and can never leave a committed head
//! behind under autocommit.

use super::sql_error;
use crate::ConversationStoreError;
use rusqlite::{OptionalExtension as _, Transaction};

pub const BASE: &str = "base";
pub const APPEND: &str = "delta";

macro_rules! address {
    () => {
        "kind=?2 AND scope_kind='conversation' AND owner_id=(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND family=0 AND key_value=?3"
    };
}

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

/// Store `content` as the whole value of one current-only document, replacing
/// its fixed base slot, and tag it with the `position` at which it became the
/// document's value. An as-of read before that position sees no value, exactly
/// as a singleton row admitted at that position does.
pub fn put_document_current(
    transaction: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
    position: Option<u64>,
    due_at: Option<&str>,
    content: &str,
) -> Result<(), ConversationStoreError> {
    // The head row is written only when it is missing or retired, so a
    // replacement mutates the one base row and nothing else.
    transaction
        .execute(
            "INSERT INTO documents(kind,scope_kind,owner_id,family,key_value,created_at,record)
             VALUES(?2,'conversation',(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END),0,?3,unixepoch(),'{\"revision\":1}')
             ON CONFLICT(kind,scope_kind,owner_id,family,key_value) DO UPDATE SET retired_at=NULL
             WHERE documents.retired_at IS NOT NULL",
            rusqlite::params![scope, kind, key],
        )
        .map_err(|error| sql_error("open document head", &error))?;
    transaction
        .execute(
            concat!(
                "DELETE FROM document_revisions WHERE document_id=(SELECT id FROM documents WHERE ",
                address!(),
                ") AND seq<>1"
            ),
            rusqlite::params![scope, kind, key],
        )
        .map_err(|error| sql_error("clear document appends", &error))?;
    transaction
        .execute(
            concat!(
                "INSERT INTO document_revisions(document_id,seq,version,scope,kind,key,form,position,due_at,content)
                 VALUES((SELECT id FROM documents WHERE ", address!(), "),1,1,rustx_conversation_row(),?2,?3,?4,?5,?6,?7)
                 ON CONFLICT(document_id,seq) DO UPDATE SET position=excluded.position,
                     due_at=excluded.due_at,content=excluded.content"
            ),
            rusqlite::params![
                scope,
                kind,
                key,
                BASE,
                position.map(to_i64).transpose()?,
                due_at,
                content
            ],
        )
        .map_err(|error| sql_error("store document base", &error))?;
    Ok(())
}

/// Store `content` as the first revision of one document that must not exist
/// yet. A second base under the same key is an error, so a frozen value can
/// never be replaced.
pub fn create_document_base(
    transaction: &Transaction<'_>,
    scope: &str,
    kind: &str,
    key: &str,
    position: Option<u64>,
    content: &str,
) -> Result<u64, ConversationStoreError> {
    transaction
        .execute(
            "INSERT INTO documents(kind,scope_kind,owner_id,family,key_value,created_at,record)
             VALUES(?2,'conversation',(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END),0,?3,unixepoch(),'{\"revision\":1}')",
            rusqlite::params![scope, kind, key],
        )
        .map_err(|error| sql_error("create document", &error))?;
    let id = transaction.last_insert_rowid();
    store_revision(transaction, id, kind, key, 1, BASE, position, content)?;
    Ok(1)
}

/// Append one suffix revision to a document. Appending to a missing or retired
/// document is an error: a suffix has no base to extend.
pub fn append_document_revision(
    transaction: &Transaction<'_>,
    scope: &str,
    kind: &str,
    key: &str,
    content: &str,
) -> Result<u64, ConversationStoreError> {
    if live_revision(transaction, scope, kind, key)?.is_none() {
        return Err(ConversationStoreError::InvalidReference(
            "document append has no stored base".into(),
        ));
    }
    let (id, appended) = advance_revision(transaction, scope, kind, key)?;
    store_revision(transaction, id, kind, key, appended, APPEND, None, content)?;
    Ok(appended)
}

/// Retire a document and drop its revisions. A retired key reads as absent and
/// keeps its revision counter, so a later base never reuses a revision.
pub fn retire_document(
    transaction: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
) -> Result<(), ConversationStoreError> {
    transaction
        .execute(
            concat!(
                "DELETE FROM document_revisions WHERE document_id=(SELECT id FROM documents WHERE ",
                address!(),
                ")"
            ),
            rusqlite::params![scope, kind, key],
        )
        .map_err(|error| sql_error("clear retired document revisions", &error))?;
    transaction
        .execute(
            concat!(
                "UPDATE documents SET record=json_set(record,'$.revision',(record->>'$.revision')+1),retired_at=unixepoch() WHERE ",
                address!()
            ),
            rusqlite::params![scope, kind, key],
        )
        .map_err(|error| sql_error("retire document", &error))?;
    Ok(())
}

/// Delete a document and its revisions from a namespace that never reuses keys.
pub fn delete_document(
    transaction: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
) -> Result<(), ConversationStoreError> {
    for sql in [
        concat!(
            "DELETE FROM document_revisions WHERE document_id=(SELECT id FROM documents WHERE ",
            address!(),
            ")"
        ),
        concat!("DELETE FROM documents WHERE ", address!()),
    ] {
        transaction
            .execute(sql, rusqlite::params![scope, kind, key])
            .map_err(|error| sql_error("delete document", &error))?;
    }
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
            concat!("SELECT form,content FROM document_revisions WHERE document_id=(SELECT id FROM documents WHERE ", address!(), ") ORDER BY seq"),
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

/// Read the current base if its admission is at or before the requested cut.
pub fn read_positioned_document(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
    through: u64,
) -> Result<Option<String>, ConversationStoreError> {
    connection
        .query_row(
            concat!("SELECT content FROM document_revisions WHERE document_id=(SELECT id FROM documents WHERE ",
                address!(), " AND retired_at IS NULL) AND seq=1 AND position<=?4"),
            rusqlite::params![scope, kind, key, to_i64(through)?],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sql_error("read positioned document", &error))
}

/// Advance an existing document and return its row ID and new revision.
fn advance_revision(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
) -> Result<(i64, u64), ConversationStoreError> {
    connection
        .query_row(
            concat!("UPDATE documents SET record=json_set(record,'$.revision',(record->>'$.revision')+1) WHERE ",
                    address!(), " AND retired_at IS NULL RETURNING id,record->>'$.revision'"),
            rusqlite::params![scope, kind, key],
            |row| Ok((row.get(0)?,row.get(1)?)),
        )
        .map_err(|error| sql_error("advance document revision", &error))
}

/// The newest revision of a live document, or `None` when it is absent or retired.
pub(crate) fn live_revision(
    connection: &rusqlite::Connection,
    scope: &str,
    kind: &str,
    key: &str,
) -> Result<Option<u64>, ConversationStoreError> {
    connection
        .query_row(
            concat!(
                "SELECT record->>'$.revision' FROM documents WHERE ",
                address!(),
                " AND retired_at IS NULL"
            ),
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
    id: i64,
    kind: &str,
    key: &str,
    revision: u64,
    form: &str,
    position: Option<u64>,
    content: &str,
) -> Result<(), ConversationStoreError> {
    connection
        .execute(
            "INSERT INTO document_revisions(document_id,seq,version,scope,kind,key,form,position,content)
             VALUES(?1,?2,?2,rustx_conversation_row(),?3,?4,?5,?6,?7)",
            rusqlite::params![
                id,
                to_i64(revision)?,
                kind,
                key,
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
        append_document_revision, create_document_base, put_document_current, read_document,
        read_positioned_document, retire_document,
    };
    use crate::sqlite::SqliteConversationStore;
    use rustx_types::runtime::identity::ConversationId;

    const CONVERSATION: &str = "conv_012a15b6-1fab-7b45-a849-f22b681fd8ab";

    #[test]
    fn a_base_replaces_the_fixed_slot_and_appends_extend_it() {
        let store =
            SqliteConversationStore::in_memory(ConversationId::new(CONVERSATION)).expect("store");
        let mut connection = store.lock().expect("lock");
        let tx = connection.transaction().expect("transaction");
        put_document_current(&tx, CONVERSATION, "goal", "", None, None, "{\"v\":1}").expect("base");
        assert_eq!(
            append_document_revision(&tx, CONVERSATION, "goal", "", "{\"v\":2}").expect("append"),
            2
        );
        let value = read_document(&tx, CONVERSATION, "goal", "")
            .expect("read")
            .expect("present");
        assert_eq!(value.content, "{\"v\":1}");
        assert_eq!(value.appends, ["{\"v\":2}"]);

        // A current-only base replaces the slot and drops every append.
        put_document_current(&tx, CONVERSATION, "goal", "", None, None, "{\"v\":3}")
            .expect("rebase");
        let value = read_document(&tx, CONVERSATION, "goal", "")
            .expect("read")
            .expect("present");
        assert_eq!(value.content, "{\"v\":3}");
        assert_eq!(value.appends, Vec::<String>::new());
    }

    #[test]
    fn retirement_reads_as_absent_and_an_append_needs_a_base() {
        let store =
            SqliteConversationStore::in_memory(ConversationId::new(CONVERSATION)).expect("store");
        let mut connection = store.lock().expect("lock");
        let tx = connection.transaction().expect("transaction");
        assert!(append_document_revision(&tx, CONVERSATION, "authority", "agent-1", "{}").is_err());
        put_document_current(&tx, CONVERSATION, "authority", "agent-1", None, None, "{}")
            .expect("base");
        retire_document(&tx, CONVERSATION, "authority", "agent-1").expect("retire");
        assert_eq!(
            read_document(&tx, CONVERSATION, "authority", "agent-1").expect("read"),
            None
        );
        assert!(append_document_revision(&tx, CONVERSATION, "authority", "agent-1", "{}").is_err());
        // A retired key can be stored again.
        put_document_current(&tx, CONVERSATION, "authority", "agent-1", None, None, "{}")
            .expect("recreate");
        assert_eq!(
            read_document(&tx, CONVERSATION, "authority", "agent-1")
                .expect("read")
                .expect("present")
                .content,
            "{}"
        );
        // Retiring an absent key is a no-op, not a new row.
        retire_document(&tx, CONVERSATION, "authority", "agent-2").expect("absent retire");
        assert_eq!(
            read_document(&tx, CONVERSATION, "authority", "agent-2").expect("read"),
            None
        );
    }

    #[test]
    fn an_admitted_base_carries_its_position_and_a_frozen_key_is_write_once() {
        let store =
            SqliteConversationStore::in_memory(ConversationId::new(CONVERSATION)).expect("store");
        let mut connection = store.lock().expect("lock");
        let tx = connection.transaction().expect("transaction");
        put_document_current(&tx, CONVERSATION, "goal", "", Some(7), None, "{\"v\":1}")
            .expect("base");
        assert_eq!(
            read_positioned_document(&tx, CONVERSATION, "goal", "", 7)
                .expect("position")
                .as_deref(),
            Some("{\"v\":1}")
        );
        assert_eq!(
            read_positioned_document(&tx, CONVERSATION, "goal", "absent", 7).expect("absent"),
            None
        );
        put_document_current(&tx, CONVERSATION, "goal", "", Some(9), None, "{\"v\":2}")
            .expect("rebase");
        assert_eq!(
            read_positioned_document(&tx, CONVERSATION, "goal", "", 7).expect("historical cut"),
            None
        );
        assert_eq!(
            read_positioned_document(&tx, CONVERSATION, "goal", "", 9)
                .expect("rebase position")
                .as_deref(),
            Some("{\"v\":2}")
        );
        assert_eq!(
            read_document(&tx, CONVERSATION, "goal", "")
                .expect("read")
                .expect("present")
                .content,
            "{\"v\":2}"
        );

        assert_eq!(
            create_document_base(&tx, CONVERSATION, "authority", "agent-1", None, "{}")
                .expect("create"),
            1
        );
        assert!(
            create_document_base(
                &tx,
                CONVERSATION,
                "authority",
                "agent-1",
                None,
                "{\"other\":1}"
            )
            .is_err()
        );
        assert_eq!(
            read_document(&tx, CONVERSATION, "authority", "agent-1")
                .expect("read")
                .expect("present")
                .content,
            "{}"
        );
    }

    #[test]
    fn a_replacement_mutates_one_row() {
        let store =
            SqliteConversationStore::in_memory(ConversationId::new(CONVERSATION)).expect("store");
        let mut connection = store.lock().expect("lock");
        let tx = connection.transaction().expect("transaction");
        put_document_current(&tx, CONVERSATION, "goal", "", None, None, "{\"v\":1}").expect("base");
        let before = tx.total_changes();
        put_document_current(&tx, CONVERSATION, "goal", "", None, None, "{\"v\":2}")
            .expect("rebase");
        assert_eq!(tx.total_changes() - before, 1);
    }
}

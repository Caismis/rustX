//! `entries`: the position-ordered record spine of one Conversation.
//!
//! During L4 `position` is allocated from the same `rustx_store`
//! `next_event_sequence` counter as `events.sequence`, inside the caller's
//! transaction. A domain can therefore move onto `entries` alone, gaps are
//! impossible, and cross-domain order survives while `events` still exists.

use super::{encode, sql_error};
use crate::ConversationStoreError;
use rustx_types::runtime::identity::ConversationId;

/// Why an entry is in the readable context of its Conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryContext {
    /// Not part of the readable context (execution facts and the like).
    None,
    /// An ordinary message of the conversation.
    Messages,
    /// A change to the system side of the context (goal, todos, compaction).
    SystemChange,
    /// A context head: a compaction boundary at `position`.
    Head,
}

impl EntryContext {
    const fn code(self) -> i64 {
        match self {
            Self::None => 0,
            Self::Messages => 1,
            Self::SystemChange => 2,
            Self::Head => 3,
        }
    }
}

/// One stored entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub position: u64,
    pub context: EntryContext,
    pub kind: String,
    /// The compaction head position, present only for [`EntryContext::Head`].
    pub head: Option<u64>,
    /// Unix milliseconds at which the record was stored.
    pub at: i64,
    pub record: String,
}

/// Append one entry and return its allocated position.
///
/// `record` is the JSON body of one domain record; the caller owns its shape.
/// `head` must be present exactly when `context` is [`EntryContext::Head`].
pub fn append_entry(
    transaction: &rusqlite::Transaction<'_>,
    conversation: &ConversationId,
    context: EntryContext,
    kind: &str,
    head: Option<u64>,
    at: i64,
    record: &impl serde::Serialize,
) -> Result<u64, ConversationStoreError> {
    let record = encode(record, "entry")?;
    let position = allocate_position(transaction)?;
    let head = head.map(position_to_i64).transpose()?;
    transaction
        .execute(
            "INSERT INTO entries(conversation_id, position, context, kind, head, at, record)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                conversation.as_str(),
                position,
                context.code(),
                kind,
                head,
                at,
                record
            ],
        )
        .map_err(|error| sql_error("append entry", &error))?;
    position_to_u64(position)
}

/// Read the entries of one Conversation in `from..=to`, ascending.
pub fn read_entries(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    from: u64,
    to: u64,
) -> Result<Vec<Entry>, ConversationStoreError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT position, context, kind, head, at, record FROM entries
             WHERE conversation_id = ?1 AND position BETWEEN ?2 AND ?3 ORDER BY position",
        )
        .map_err(|error| sql_error("prepare entry read", &error))?;
    let rows = statement
        .query_map(
            rusqlite::params![
                conversation.as_str(),
                position_to_i64(from)?,
                position_to_i64(to)?
            ],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                ))
            },
        )
        .map_err(|error| sql_error("read entries", &error))?;
    let mut entries = Vec::new();
    for row in rows {
        let (position, context, kind, head, at, record) =
            row.map_err(|error| sql_error("read entry row", &error))?;
        entries.push(Entry {
            position: position_to_u64(position)?,
            context: match context {
                0 => EntryContext::None,
                1 => EntryContext::Messages,
                2 => EntryContext::SystemChange,
                3 => EntryContext::Head,
                _ => {
                    return Err(ConversationStoreError::Storage(
                        "invalid entry context".into(),
                    ));
                }
            },
            kind,
            head: head.map(position_to_u64).transpose()?,
            at,
            record,
        });
    }
    Ok(entries)
}

/// Read and advance the shared position counter of this store.
fn allocate_position(connection: &rusqlite::Connection) -> Result<i64, ConversationStoreError> {
    let current: i64 = connection
        .query_row(
            "SELECT next_event_sequence FROM rustx_store WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .map_err(|error| sql_error("read entry position", &error))?;
    let position = current
        .checked_add(1)
        .ok_or(ConversationStoreError::SequenceExhausted)?;
    connection
        .execute(
            "UPDATE rustx_store SET next_event_sequence = ?1 WHERE id = 1",
            [position],
        )
        .map_err(|error| sql_error("advance entry position", &error))?;
    Ok(position)
}

fn position_to_u64(value: i64) -> Result<u64, ConversationStoreError> {
    u64::try_from(value)
        .map_err(|_| ConversationStoreError::Storage("negative durable position".into()))
}

fn position_to_i64(value: u64) -> Result<i64, ConversationStoreError> {
    i64::try_from(value)
        .map_err(|_| ConversationStoreError::Storage("durable position exhausted".into()))
}

#[cfg(test)]
mod tests {
    use super::{EntryContext, append_entry, read_entries};
    use crate::sqlite::SqliteConversationStore;
    use rustx_types::runtime::identity::ConversationId;

    #[test]
    fn positions_are_gap_free_and_share_the_event_counter() {
        let conversation = ConversationId::generate();
        let store = SqliteConversationStore::in_memory(conversation.clone()).expect("store");
        let mut guard = store.lock().expect("lock");
        let connection = guard.transaction().expect("transaction");
        assert_eq!(
            append_entry(
                &connection,
                &conversation,
                EntryContext::Messages,
                "user",
                None,
                1,
                &"a"
            )
            .expect("first entry"),
            1
        );
        assert_eq!(
            append_entry(
                &connection,
                &conversation,
                EntryContext::SystemChange,
                "goal",
                None,
                2,
                &"b"
            )
            .expect("second entry"),
            2
        );
        let head = append_entry(
            &connection,
            &conversation,
            EntryContext::Head,
            "compaction_completed",
            Some(2),
            3,
            &"c",
        )
        .expect("head entry");
        assert_eq!(head, 3);

        connection.commit().expect("commit");
        drop(guard);
        // An event appended through the ordinary journal continues the same
        // counter, so no gap appears between the two record families.
        let event = crate::sqlite::test_support::envelope(
            &conversation,
            "event-after-entries",
            Some(rustx_types::runtime::identity::AttemptId::new(
                "attempt-after-entries",
            )),
            rustx_types::events::types::RuntimeEvent::AttemptStarted {
                attempt_id: rustx_types::runtime::identity::AttemptId::new("attempt-after-entries"),
            },
        );
        let appended = crate::store::journal::JournalStore::append_event(&store, event)
            .expect("append event")
            .sequence;
        assert_eq!(appended, 4);

        let mut guard = store.lock().expect("lock");
        let connection = guard.transaction().expect("transaction");
        let entries = read_entries(&connection, &conversation, 1, i64::MAX as u64).expect("read");
        let positions: Vec<u64> = entries.iter().map(|entry| entry.position).collect();
        assert_eq!(positions, [1, 2, 3]);
        assert_eq!(entries[0].context, EntryContext::Messages);
        assert_eq!(entries[0].kind, "user");
        assert_eq!(entries[0].head, None);
        assert_eq!(entries[2].head, Some(2));
        assert_eq!(entries[1].record, "\"b\"");
    }

    #[test]
    fn reads_are_bounded_and_scoped_to_one_conversation() {
        let conversation = ConversationId::generate();
        let store = SqliteConversationStore::in_memory(conversation.clone()).expect("store");
        let mut guard = store.lock().expect("lock");
        let connection = guard.transaction().expect("transaction");
        for at in 1..=4 {
            append_entry(
                &connection,
                &conversation,
                EntryContext::None,
                "fact",
                None,
                at,
                &at,
            )
            .expect("append");
        }
        let page = read_entries(&connection, &conversation, 2, 3).expect("read");
        assert_eq!(
            page.iter().map(|entry| entry.at).collect::<Vec<_>>(),
            [2, 3]
        );
        // A foreign conversation has no rows even with a valid position.
        let foreign = ConversationId::generate();
        let foreign_entries =
            read_entries(&connection, &foreign, 1, i64::MAX as u64).expect("foreign read");
        assert_eq!(foreign_entries, Vec::new());
    }

    #[test]
    fn a_head_entry_must_carry_its_head_position() {
        let conversation = ConversationId::generate();
        let store = SqliteConversationStore::in_memory(conversation.clone()).expect("store");
        let mut guard = store.lock().expect("lock");
        let connection = guard.transaction().expect("transaction");
        let error = append_entry(
            &connection,
            &conversation,
            EntryContext::Head,
            "compaction_completed",
            None,
            1,
            &"x",
        )
        .expect_err("head without a position");
        assert!(error.to_string().contains("CHECK"));
    }
}

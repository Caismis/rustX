//! Durable checkpoints of the active assistant output, one append per flush.
use super::{
    Connection, ConversationId, ConversationStoreError, PublicationFrame, PublicationSettlement,
    PublicationStreamId, PublicationStreamRecord, PublicationStreamStart, Transaction, decode,
    encode, params,
};
use crate::records::documents::{append_document_revision, create_document_base};
use crate::sqlite::{sqlite_error, statements::FixedStatements, storage};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct LiveBase {
    start: PublicationStreamStart,
    terminal_sequence: Option<u64>,
    settlement: Option<PublicationSettlement>,
}

impl From<LiveBase> for PublicationStreamRecord {
    fn from(base: LiveBase) -> Self {
        Self {
            start: base.start,
            terminal_sequence: base.terminal_sequence,
            settlement: base.settlement,
        }
    }
}

pub(in crate::sqlite) fn create(
    tx: &Transaction<'_>,
    conversation: &ConversationId,
    start: &PublicationStreamStart,
) -> Result<(), ConversationStoreError> {
    let base = LiveBase {
        start: start.clone(),
        terminal_sequence: None,
        settlement: None,
    };
    create_document_base(
        tx,
        conversation.as_str(),
        "live",
        start.stream_id.as_str(),
        None,
        &encode(&base, "live document")?,
    )?;
    Ok(())
}

pub(in crate::sqlite) fn read(
    connection: &Connection,
    stream: &PublicationStreamId,
) -> Result<Option<PublicationStreamRecord>, ConversationStoreError> {
    let json = connection
        .query_row_cached(
            "SELECT content FROM addressed_revisions WHERE scope=rustx_conversation_row()
             AND kind='live' AND key=?1 AND seq=1",
            [stream.as_str()],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, format!("read live document: {error}")))?;
    json.map(|json| decode::<LiveBase>(&json, "live document").map(Into::into))
        .transpose()
}

pub(super) fn unsettled(
    connection: &Connection,
    conversation: &ConversationId,
) -> Result<Vec<PublicationStreamRecord>, ConversationStoreError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT content FROM document_revisions INDEXED BY live_document_unsettled_idx WHERE scope=(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind='live' AND seq=1
             AND json_extract(content, '$.settlement') IS NULL ORDER BY key",
        )
        .map_err(|error| sqlite_error(&error, format!("unsettled live documents: {error}")))?;
    let rows = statement
        .query_map([conversation.as_str()], |row| row.get::<_, String>(0))
        .map_err(|error| sqlite_error(&error, format!("unsettled live documents: {error}")))?;
    rows.map(|json| {
        let json = json.map_err(|error| sqlite_error(&error, error.to_string()))?;
        decode::<LiveBase>(&json, "live document").map(Into::into)
    })
    .collect()
}

pub(super) fn append(
    tx: &Transaction<'_>,
    conversation: &ConversationId,
    stream: &PublicationStreamId,
    frames: &[PublicationFrame],
) -> Result<(), ConversationStoreError> {
    append_document_revision(
        tx,
        conversation.as_str(),
        "live",
        stream.as_str(),
        &encode(&frames, "live document append")?,
    )?;
    Ok(())
}

pub(super) fn next_frame(
    connection: &Connection,
    stream: &PublicationStreamId,
) -> Result<u64, ConversationStoreError> {
    let last = connection
        .query_row_cached(
            "SELECT json_extract(content, '$[#-1].sequence') FROM addressed_revisions
             WHERE scope=rustx_conversation_row()
               AND kind='live' AND key=?1 AND seq>1 ORDER BY seq DESC LIMIT 1",
            [stream.as_str()],
            |row| row.get::<_, u64>(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, format!("read live checkpoint frontier: {error}")))?;
    last.map_or(Ok(0), |last| {
        last.checked_add(1)
            .ok_or_else(|| storage("publication sequence exhausted"))
    })
}

pub(in crate::sqlite) fn frames(
    connection: &Connection,
    stream: &PublicationStreamId,
) -> Result<Vec<PublicationFrame>, ConversationStoreError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT content FROM addressed_revisions WHERE scope=rustx_conversation_row()
             AND kind='live' AND key=?1 AND seq>1 ORDER BY seq",
        )
        .map_err(|error| sqlite_error(&error, format!("read live checkpoints: {error}")))?;
    let rows = statement
        .query_map([stream.as_str()], |row| row.get::<_, String>(0))
        .map_err(|error| sqlite_error(&error, format!("read live checkpoints: {error}")))?;
    let mut frames = Vec::new();
    for json in rows {
        let json = json.map_err(|error| sqlite_error(&error, error.to_string()))?;
        frames.extend(decode::<Vec<PublicationFrame>>(
            &json,
            "live document append",
        )?);
    }
    Ok(frames)
}

pub(in crate::sqlite) fn terminal(
    connection: &Connection,
    stream: &PublicationStreamId,
    sequence: u64,
) -> Result<(), ConversationStoreError> {
    connection
        .execute_cached(
            "UPDATE document_revisions SET content=json_set(content, '$.terminal_sequence', ?2)
             WHERE document_id=(SELECT id FROM documents WHERE kind='live' AND scope_kind='conversation'
                 AND owner_id=rustx_conversation_row() AND family=0 AND key_value=?1) AND seq=1",
            params![stream.as_str(), sequence],
        )
        .map_err(|error| sqlite_error(&error, format!("mark live document terminal: {error}")))?;
    Ok(())
}

pub(in crate::sqlite) fn settle(
    connection: &Connection,
    stream: &PublicationStreamId,
    settlement: PublicationSettlement,
) -> Result<(), ConversationStoreError> {
    connection
        .execute_cached(
            "UPDATE document_revisions SET content=json_set(content, '$.settlement', ?2)
             WHERE document_id=(SELECT id FROM documents WHERE kind='live' AND scope_kind='conversation'
                 AND owner_id=rustx_conversation_row() AND family=0 AND key_value=?1) AND seq=1",
            params![stream.as_str(), settlement.as_str()],
        )
        .map_err(|error| sqlite_error(&error, format!("settle live document: {error}")))?;
    connection
        .execute_cached(
            "DELETE FROM document_revisions WHERE document_id=(SELECT id FROM documents WHERE kind='live' AND scope_kind='conversation'
                 AND owner_id=rustx_conversation_row() AND family=0 AND key_value=?1) AND seq>1",
            [stream.as_str()],
        )
        .map_err(|error| sqlite_error(&error, format!("discard live checkpoints: {error}")))?;
    Ok(())
}

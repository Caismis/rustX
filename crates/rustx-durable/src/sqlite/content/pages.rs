//! Frozen byte representations for messages larger than the inline read budget.
//! The document head holds the byte length. Revision n+1 owns page n.
use super::{
    ArtifactId, CONTENT_READ_MAX_BYTES, CanonicalContentComponent, Connection, ConversationId,
    ConversationStoreError, Engine, FixedStatements, MessageBlock, OptionalExtension, Rep, Value,
    artifact, artifact_id, block_metadata, canonical_json, invalid, message_metadata, params,
    payload, range_index, record_read, storage,
};
use CanonicalContentComponent::{BlockMetadata, MessageMetadata as Metadata, Payload, TodoEffects};
use base64::engine::general_purpose::STANDARD;

const PAGE: usize = CONTENT_READ_MAX_BYTES as usize;
const INLINE: usize = 4096;

fn key(position: u64, block: u32, component: CanonicalContentComponent, rep: Rep) -> String {
    format!("{position}/{block}/{}/{}", component.key(), rep.key())
}

pub(crate) fn raw_key(position: u64, block: u32) -> String {
    key(position, block, Payload, Rep::RawJsonUtf8)
}

fn page_digest(id: i64, page: usize, bytes: &[u8]) -> blake3::Hash {
    let mut hash = blake3::Hasher::new();
    hash.update(&id.to_le_bytes());
    hash.update(&(page as u64).to_le_bytes());
    hash.update(bytes);
    hash.finalize()
}

pub(crate) fn store(
    connection: &Connection,
    key: &str,
    bytes: &[u8],
) -> Result<(), ConversationStoreError> {
    connection.execute_cached(
        "INSERT INTO documents(kind,scope_kind,owner_id,family,key_value,created_at,record)
         VALUES('content_range','conversation',rustx_conversation_row(),0,?1,unixepoch(),json_object('bytes',?2,'revision',?3))",
        params![key,bytes.len(),bytes.len().div_ceil(PAGE).max(1)],
    ).map_err(|e| super::super::sqlite_error(&e,e.to_string()))?;
    let id = connection.last_insert_rowid();
    for (page, chunk) in bytes.chunks(PAGE).enumerate() {
        connection.execute_cached(
            "INSERT INTO document_revisions(document_id,seq,version,scope,kind,key,form,content)
             VALUES(?1,?2,1,rustx_conversation_row(),'content_range',?3,CASE WHEN ?2=1 THEN 'base' ELSE 'delta' END,json_object('data',?4,'digest',?5))",
            params![id,page+1,key,STANDARD.encode(chunk),page_digest(id,page,chunk).to_hex().as_str()],
        ).map_err(|e| super::super::sqlite_error(&e,e.to_string()))?;
    }
    Ok(())
}

pub(super) fn lookup(
    connection: &Connection,
    key: &str,
) -> Result<Option<Value>, ConversationStoreError> {
    connection.query_row_cached(
        "SELECT id,record->>'$.bytes' FROM documents WHERE kind='content_range' AND scope_kind='conversation'
         AND owner_id=rustx_conversation_row() AND family=0 AND key_value=?1 AND retired_at IS NULL",
        [key], |row| Ok(Value::Pages { id: row.get(0)?, len: row.get(1)? }),
    ).optional().map_err(|e| super::super::sqlite_error(&e,e.to_string()))
}

pub(super) fn read(
    connection: &Connection,
    id: i64,
    len: u64,
    offset: u64,
    end: u64,
) -> Result<Vec<u8>, ConversationStoreError> {
    let end = range_index(end)?;
    let mut cursor = range_index(offset)?;
    let mut bytes = Vec::with_capacity(end - cursor);
    while cursor < end {
        let page = cursor / PAGE;
        let (encoded,digest): (String,String) = connection.query_row_cached(
            "SELECT content->>'$.data',content->>'$.digest' FROM document_revisions WHERE document_id=?1 AND seq=?2 AND version=1 AND kind='content_range' AND octet_length(content)<=?3",
            params![id,page+1,PAGE*2], |row| Ok((row.get(0)?,row.get(1)?)),
        ).optional().map_err(|e| super::super::sqlite_error(&e,e.to_string()))?.ok_or_else(invalid)?;
        let chunk = STANDARD.decode(encoded).map_err(|_| invalid())?;
        record_read(chunk.len());
        if chunk.len() != (range_index(len)? - page * PAGE).min(PAGE)
            || page_digest(id, page, &chunk).to_hex().as_str() != digest
        {
            return Err(invalid());
        }
        let from = cursor % PAGE;
        let take = (end - cursor).min(chunk.len() - from);
        bytes.extend_from_slice(&chunk[from..from + take]);
        cursor += take;
    }
    Ok(bytes)
}

pub(crate) fn index_message(
    connection: &Connection,
    position: u64,
    message: &MessageBlock,
) -> Result<(), ConversationStoreError> {
    if crate::observation::bounded::encoded_len_admitted(message, INLINE).is_some() {
        return Ok(());
    }
    let conversation: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |row| row.get(0))
        .map_err(|e| storage(e.to_string()))?;
    let locator = super::super::observation::message_locator(message.id(), position);
    let metadata = message_metadata(&ConversationId::new(conversation), message, &locator)?;
    store(
        connection,
        &key(position, 0, Metadata, Rep::CanonicalJsonV1),
        &metadata,
    )?;
    if let MessageBlock::Tool(tool) = message
        && !tool.result.todo_effects.is_empty()
    {
        store(
            connection,
            &key(position, 0, TodoEffects, Rep::CanonicalJsonV1),
            &canonical_json(&tool.result.todo_effects)?,
        )?;
    }
    for index in 0..super::super::observation::canonical_blocks::count(message) {
        let block = u32::try_from(index).map_err(|_| invalid())?;
        let save = |component, rep, bytes: &[u8]| {
            store(connection, &key(position, block, component, rep), bytes)
        };
        save(
            BlockMetadata,
            Rep::CanonicalJsonV1,
            &block_metadata(message, index)?.ok_or_else(invalid)?,
        )?;
        for rep in [Rep::Utf8Text, Rep::CanonicalJsonV1] {
            if let Some(bytes) = payload(message, index, rep)? {
                save(Payload, rep, &bytes)?;
            }
        }
        if let Some(id) = artifact_id(message, index) {
            save(Payload, Rep::BinaryBytes, id.as_str().as_bytes())?;
        }
    }
    Ok(())
}

pub(super) enum CanonicalField {
    Inline,
    Indexed(Option<Value>),
}

/// A missing metadata head means the message is inline. For indexed messages
/// the requested field can itself be absent (for example text on an image).
pub(super) fn canonical(
    connection: &Connection,
    position: u64,
    block: u32,
    component: CanonicalContentComponent,
    rep: Rep,
) -> Result<CanonicalField, ConversationStoreError> {
    let marker = key(position, 0, Metadata, Rep::CanonicalJsonV1);
    let Some(metadata) = lookup(connection, &marker)? else {
        return Ok(CanonicalField::Inline);
    };
    // Validate the canonical owner without decoding the entire message for each range.
    let valid = connection
        .query_row_cached(
            "SELECT message_object FROM ledger_entries WHERE message_ordinal=?1",
            [position],
            |row| row.get::<_, bool>(0),
        )
        .map_err(|e| super::super::sqlite_error(&e, e.to_string()))?;
    if !valid {
        return Err(invalid());
    }
    let field = key(position, block, component, rep);
    if field == marker {
        return Ok(CanonicalField::Indexed(Some(metadata)));
    }
    if let Some(value) = lookup(connection, &field)? {
        if rep == Rep::BinaryBytes {
            let len = value.len();
            let id = String::from_utf8(value.range(connection, 0, len)?).map_err(|_| invalid())?;
            return Ok(CanonicalField::Indexed(artifact(
                connection,
                &ArtifactId::new(id),
            )));
        }
        return Ok(CanonicalField::Indexed(Some(value)));
    }
    Ok(CanonicalField::Indexed(None))
}

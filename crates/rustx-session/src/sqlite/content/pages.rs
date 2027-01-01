use super::{
    ArtifactId, CONTENT_READ_MAX_BYTES, CanonicalContentComponent, Connection, ConversationId,
    FixedStatements, MessageBlock, OptionalExtension, Rep, StoreError, Value, artifact,
    artifact_id, block_metadata, canonical_json, invalid, message_metadata, params, payload,
    range_index, record_read, storage,
};
use CanonicalContentComponent::{BlockMetadata, MessageMetadata as Metadata, Payload, TodoEffects};

const PAGE: usize = CONTENT_READ_MAX_BYTES as usize;
pub(crate) const INLINE: usize = 4096;

fn key(position: u64, block: u32, component: CanonicalContentComponent, rep: Rep) -> String {
    format!("{position}/{block}/{}/{}", component.key(), rep.key())
}

pub(crate) fn raw_key(position: u64, block: u32) -> String {
    key(position, block, Payload, Rep::RawJsonUtf8)
}

pub(crate) fn store(connection: &Connection, key: &str, bytes: &[u8]) -> Result<(), StoreError> {
    // The first page carries the descriptor, including for an empty value.
    for page in 0..bytes.len().div_ceil(PAGE).max(1) {
        let rest = &bytes[page * PAGE..];
        let chunk = &rest[..rest.len().min(PAGE)];
        connection
            .execute_cached(
                "INSERT INTO content_pages(scope,key,seq,total_bytes,data,digest)
             VALUES(rustx_conversation_row(),?1,?2,CASE WHEN ?2=1 THEN ?3 END,?4,
                    rustx_page_digest(rustx_conversation_row(),?2,?3,?1,?4))",
                params![key, page + 1, bytes.len(), chunk],
            )
            .map_err(|e| super::super::sqlite_error(&e, e.to_string()))?;
    }
    Ok(())
}

pub(super) fn lookup(connection: &Connection, key: &str) -> Result<Option<Value>, StoreError> {
    connection.query_row_cached(
        "SELECT total_bytes FROM content_pages WHERE scope=rustx_conversation_row() AND key=?1 AND seq=1",
        [key], |row| Ok(Value::Pages { key: key.to_owned(), len: row.get(0)? }),
    ).optional().map_err(|e| super::super::sqlite_error(&e,e.to_string()))
}

pub(super) fn read(
    connection: &Connection,
    key: &str,
    len: u64,
    offset: u64,
    end: u64,
) -> Result<Vec<u8>, StoreError> {
    let end = range_index(end)?;
    let mut cursor = range_index(offset)?;
    let mut bytes = Vec::with_capacity(end - cursor);
    while cursor < end {
        let page = cursor / PAGE;
        let expected = (range_index(len)? - page * PAGE).min(PAGE);
        let chunk: Vec<u8> = connection
            .query_row_cached(
                "SELECT data FROM content_pages
             WHERE scope=rustx_conversation_row() AND key=?1 AND seq=?2
               AND length(data)=?3 AND digest=rustx_page_digest(scope,seq,?4,key,data)",
                params![key, page + 1, expected, len],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| super::super::sqlite_error(&e, e.to_string()))?
            .ok_or_else(invalid)?;
        record_read(chunk.len());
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
) -> Result<Option<usize>, StoreError> {
    if let Some(bytes) = crate::observation::bounded::encoded_len_admitted(message, INLINE) {
        return Ok(Some(bytes));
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
    Ok(None)
}

pub(super) enum CanonicalField {
    Inline,
    Indexed(Option<Value>),
}

pub(super) fn canonical(
    connection: &Connection,
    position: u64,
    block: u32,
    component: CanonicalContentComponent,
    rep: Rep,
) -> Result<CanonicalField, StoreError> {
    let marker = key(position, 0, Metadata, Rep::CanonicalJsonV1);
    let Some(metadata) = lookup(connection, &marker)? else {
        return Ok(CanonicalField::Inline);
    };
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

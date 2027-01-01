//! Only unfinished responses need a prefix. The first chunk owns its identity.
use super::{
    Connection, PublicationFrame, PublicationStreamId, PublicationStreamStart, StoreError, decode,
    encode, storage,
};
use crate::sqlite::statements::FixedStatements;
use rusqlite::{OptionalExtension, params};

pub(in crate::sqlite) fn read(
    db: &Connection,
    stream: &PublicationStreamId,
) -> Result<Option<PublicationStreamStart>, StoreError> {
    let start=db.query_row_cached(
        "SELECT generation FROM output_chunks WHERE conversation_id=rustx_conversation_row() AND stream=?1 AND first_frame=0",
        [stream.as_str()],|row|row.get::<_,String>(0),
    ).optional().map_err(|e|storage(e.to_string()))?;
    start.map(|json| decode(&json, "generation")).transpose()
}

pub(super) fn active(db: &Connection) -> Result<Vec<PublicationStreamStart>, StoreError> {
    let mut q=db.prepare_cached("SELECT generation FROM output_chunks WHERE conversation_id=rustx_conversation_row() AND first_frame=0").map_err(|e|storage(e.to_string()))?;
    q.query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| storage(e.to_string()))?
        .map(|json| decode(&json.map_err(|e| storage(e.to_string()))?, "generation"))
        .collect()
}

pub(super) fn checkpoint(
    db: &Connection,
    start: &PublicationStreamStart,
    frames: &[&PublicationFrame],
) -> Result<(), StoreError> {
    let Some(first) = frames.first() else {
        return Ok(());
    };
    let generation = (first.sequence == 0)
        .then(|| encode(start, "generation"))
        .transpose()?;
    let changed=db.execute_cached(
        "INSERT INTO output_chunks(conversation_id,stream,first_frame,generation,frames)
         SELECT id,?1,?2,?3,?4 FROM conversations
         WHERE id=rustx_conversation_row() AND primary_request=?5 AND active_attempt=?6 AND task->>'$.phase'='request'",
        params![start.stream_id.as_str(),first.sequence,generation,encode(&frames,"stream checkpoint")?,start.request_id.as_str(),start.attempt_id.as_str()],
    ).map_err(|e| storage(e.to_string()))?;
    if changed != 1 {
        return Err(StoreError::PublicationViolation(
            "no matching live request".into(),
        ));
    }
    Ok(())
}

pub(in crate::sqlite) fn frames(
    db: &Connection,
    start: &PublicationStreamStart,
) -> Result<Vec<PublicationFrame>, StoreError> {
    let mut q=db.prepare_cached("SELECT frames,generation FROM output_chunks WHERE conversation_id=rustx_conversation_row() AND stream=?1 ORDER BY first_frame").map_err(|e|storage(e.to_string()))?;
    let mut frames = Vec::new();
    let mut rows = q
        .query([start.stream_id.as_str()])
        .map_err(|e| storage(e.to_string()))?;
    while let Some(row) = rows.next().map_err(|e| storage(e.to_string()))? {
        if frames.is_empty() {
            let identity: String = row.get(1).map_err(|e| storage(e.to_string()))?;
            if decode::<PublicationStreamStart>(&identity, "generation")? != *start {
                return Err(StoreError::PublicationViolation(
                    "checkpoint belongs to another request".into(),
                ));
            }
        }
        frames.extend(decode::<Vec<PublicationFrame>>(
            &row.get::<_, String>(0)
                .map_err(|e| storage(e.to_string()))?,
            "stream checkpoint",
        )?);
    }
    Ok(frames)
}

pub(in crate::sqlite) fn clear(
    db: &Connection,
    stream: &PublicationStreamId,
) -> Result<(), StoreError> {
    db.execute_cached(
        "DELETE FROM output_chunks WHERE conversation_id=rustx_conversation_row() AND stream=?1",
        [stream.as_str()],
    )
    .map_err(|e| storage(e.to_string()))?;
    Ok(())
}

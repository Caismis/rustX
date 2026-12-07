//! Original owner fields read from inherited provenance.
use super::{Connection, ConversationStoreError, OptionalExtension, params, storage};
use crate::observation::turn::{AttemptIdentitySource, InheritedAttemptIdentityKind as Kind};

fn domain(kind: Kind, ordinal: u64) -> String {
    match kind {
        Kind::Turn => format!("transcript.turns.{ordinal}.identity"),
        Kind::Response => format!("transcript.responses.{ordinal}.identity"),
    }
}
fn inherited_attempt(
    connection: &Connection,
    kind: Kind,
    ordinal: u64,
) -> Result<String, ConversationStoreError> {
    let sql = match kind {
        Kind::Turn => {
            "SELECT json_extract(provenance_payload,'$.id.attempt_id') FROM document_revisions WHERE kind='turn_provenance' AND scope=(SELECT id FROM conversations WHERE rowid=1) AND provenance_ordinal=?1"
        }
        Kind::Response => {
            "SELECT json_extract(provenance_payload,'$.origin.attempt_id') FROM document_revisions WHERE kind='response_provenance' AND scope=(SELECT id FROM conversations WHERE rowid=1) AND provenance_ordinal=?1"
        }
    };
    connection
        .query_row(sql, [ordinal], |row| row.get(0))
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, "original inherited owner field unavailable")
        })
}

pub fn inherited(
    connection: &Connection,
    kind: Kind,
    ordinal: u64,
) -> Result<AttemptIdentitySource, ConversationStoreError> {
    let attempt = inherited_attempt(connection, kind, ordinal)?;
    let encoded_bytes = super::observation_request_summary::serialized_bytes(&attempt)?;
    Ok(AttemptIdentitySource::Inherited {
        kind,
        ordinal,
        domain: domain(kind, ordinal),
        encoded_bytes,
    })
}
pub fn journal(
    sequence: u64,
    attempt: &rustx_types::runtime::identity::AttemptId,
) -> Result<AttemptIdentitySource, ConversationStoreError> {
    let encoded_bytes = super::observation_request_summary::serialized_bytes(&attempt.as_str())?;
    Ok(AttemptIdentitySource::Journal {
        field: crate::observation::tool::JournalFieldRef {
            sequence,
            path: vec!["attempt_id".into()],
            encoded_bytes,
        },
        domain: format!("journal.{sequence}"),
    })
}

pub fn response_owner(
    connection: &Connection,
    conversation: &rustx_types::runtime::identity::ConversationId,
    attempt: &rustx_types::runtime::identity::AttemptId,
) -> Result<AttemptIdentitySource, ConversationStoreError> {
    let turn: Option<u64> = connection.query_row(
        "SELECT provenance_ordinal FROM document_revisions WHERE kind='turn_provenance' AND scope=(SELECT id FROM conversations WHERE rowid=1) AND json_extract(provenance_payload,'$.id.conversation_id')=?1 AND json_extract(provenance_payload,'$.id.attempt_id')=?2",
        params![conversation.as_str(),attempt.as_str()], |row| row.get(0),
    ).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    if let Some(ordinal) = turn {
        return inherited(connection, Kind::Turn, ordinal);
    }
    let ordinal: u64 = connection.query_row(
        "SELECT provenance_ordinal FROM document_revisions WHERE kind='response_provenance' AND scope=(SELECT id FROM conversations WHERE rowid=1) AND json_extract(provenance_payload,'$.origin.conversation_id')=?1 AND json_extract(provenance_payload,'$.origin.attempt_id')=?2 ORDER BY provenance_ordinal LIMIT 1",
        params![conversation.as_str(),attempt.as_str()], |row| row.get(0),
    ).map_err(|error|crate::sqlite::sqlite_error(&error,"original response owner unavailable"))?;
    inherited(connection, Kind::Response, ordinal)
}
pub fn read(
    connection: &Connection,
    cut: &crate::observation::ObservationReadCut,
    kind: Kind,
    ordinal: u64,
    offset: u64,
    max_bytes: u32,
) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
    let visible: bool = match kind {
        Kind::Turn => connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM document_revisions p JOIN conversations b ON b.rowid=1 AND json_type(b.record,'$.seed') IS NOT NULL WHERE p.kind='turn_provenance' AND p.scope=(SELECT id FROM conversations WHERE rowid=1) AND p.provenance_ordinal=?1 AND p.provenance_ordinal<(b.record->>'$.seed.turns') AND (b.record->>'$.seed.messages')<=?2 AND (b.record->>'$.seed.transcript')<=?3)",
            params![ordinal,cut.ledger_through,cut.read.transcript], |row| row.get(0),
        ),
        Kind::Response => connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM document_revisions WHERE kind='response_provenance' AND scope=(SELECT id FROM conversations WHERE rowid=1) AND provenance_ordinal=?1 AND closing_ledger_position<=?2)",
            params![ordinal,cut.ledger_through], |row| row.get(0),
        ),
    }.map_err(|error|storage(error.to_string()))?;
    if !visible {
        return Err(ConversationStoreError::InvalidReference(
            "original inherited owner outside cut".into(),
        ));
    }
    let attempt = inherited_attempt(connection, kind, ordinal)?;
    super::content::value_chunk(
        &super::content::structural_json(&attempt)?,
        offset,
        max_bytes,
    )
}

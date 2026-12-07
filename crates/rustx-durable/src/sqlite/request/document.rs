//! Frozen request bindings written with their request-start fact.

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use rustx_types::model::selected_input::SelectedInputManifest;
use rustx_types::runtime::identity::{ConversationId, MessageId, RequestId};
use serde::Serialize;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use super::snapshot::stored_snapshot_digest;
use crate::model::snapshot::RequestSnapshot;
use crate::records::documents::create_document_base;
use crate::sqlite::statements::FixedStatements;
use crate::sqlite::{ConversationStoreError, observation_request_summary, storage};

pub(crate) const REQUEST: &str = "request";

#[derive(Serialize)]
struct RequestDocument<'a> {
    snapshot: &'a RawValue,
    input: &'a RawValue,
    input_digest: String,
    manifest_digest: String,
    predecessor: Option<String>,
    retry_message_id: Option<&'a MessageId>,
    summary: crate::observation::RequestReadSummary,
}

pub(crate) fn freeze(
    transaction: &Transaction<'_>,
    conversation: &ConversationId,
    start_position: u64,
    snapshot: &RequestSnapshot,
    json: &str,
    input: &str,
    retry_message_id: Option<&MessageId>,
) -> Result<String, ConversationStoreError> {
    let predecessor = transaction
        .query_row_cached(
            "SELECT event_request_id FROM entries INDEXED BY entries_journal_primary_request_kind_idx
             WHERE conversation_id=rustx_conversation_row() AND event_owner_kind='agent'
               AND event_kind='model_request_started' ORDER BY wire_sequence DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage(error.to_string()))?;
    let input_digest = input_digest(input);
    let document = RequestDocument {
        snapshot: serde_json::from_str(json).map_err(|error| storage(error.to_string()))?,
        input: serde_json::from_str(input).map_err(|error| storage(error.to_string()))?,
        manifest_digest: stored_snapshot_digest(json, &input_digest),
        input_digest,
        predecessor,
        retry_message_id,
        summary: observation_request_summary::summarize(snapshot)?,
    };
    let content = serde_json::to_string(&document).map_err(|error| storage(error.to_string()))?;
    create_document_base(
        transaction,
        conversation.as_str(),
        REQUEST,
        snapshot.request_id.as_str(),
        Some(start_position),
        &content,
    )?;
    Ok(content)
}

const MAX_INPUT_ITEMS: usize = 8192;

pub(super) fn encode_input(snapshot: &RequestSnapshot) -> Result<String, ConversationStoreError> {
    if snapshot.input.len() > MAX_INPUT_ITEMS
        || snapshot
            .input
            .root
            .as_ref()
            .is_some_and(|root| root.frozen_count != root.count)
    {
        return Err(ConversationStoreError::InvalidReference(
            "selected input lacks bounded frozen evidence".into(),
        ));
    }
    super::configuration::encode(&snapshot.input, super::configuration::MAX_BYTES)
}

fn input_digest(json: &str) -> String {
    format!("{:x}", Sha256::digest(json.as_bytes()))
}

pub(super) fn load_input(
    connection: &Connection,
    request: &RequestId,
    digest: &str,
    max_bytes: usize,
) -> Result<SelectedInputManifest, ConversationStoreError> {
    let json: Option<String> = connection
        .query_row_cached(
            "SELECT CASE WHEN octet_length(content->'$.input')<=?2
                               AND json_type(content,'$.input')='array'
                               AND json_array_length(content,'$.input')<=?3
                         THEN content->'$.input' END
             FROM addressed_revisions WHERE kind='request' AND key=?1
               AND scope=rustx_conversation_row()",
            params![request.as_str(), max_bytes, MAX_INPUT_ITEMS],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage(error.to_string()))?
        .flatten();
    let json = json.ok_or_else(|| {
        crate::context_resources::bound(
            "historical frozen request input exceeds materialization bound",
        )
    })?;
    if input_digest(&json) != digest {
        return Err(ConversationStoreError::InvalidReference(
            "frozen request input integrity mismatch".into(),
        ));
    }
    crate::sqlite::decode(&json, "frozen request selected input")
}

pub(crate) fn position(
    connection: &Connection,
    request: &RequestId,
) -> Result<Option<u64>, ConversationStoreError> {
    connection
        .query_row(
            "SELECT position FROM addressed_revisions WHERE kind='request' AND key=?1
             AND scope=rustx_conversation_row()",
            [request.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage(error.to_string()))
}

pub(crate) fn wire_sequence(
    connection: &Connection,
    request: &RequestId,
) -> Result<Option<u64>, ConversationStoreError> {
    connection
        .query_row_cached(
            "SELECT e.wire_sequence FROM addressed_revisions r CROSS JOIN entries e
              ON e.id=r.position AND e.conversation_id=r.scope
             WHERE r.kind='request' AND r.key=?1 AND r.scope=rustx_conversation_row()",
            [request.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map(Option::flatten)
        .map_err(|error| storage(error.to_string()))
}

pub(crate) fn matches(
    connection: &Connection,
    request: &RequestId,
    content: &str,
) -> Result<bool, ConversationStoreError> {
    connection
        .query_row(
            "SELECT content=?2 FROM addressed_revisions WHERE kind='request' AND key=?1
             AND scope=rustx_conversation_row()",
            params![request.as_str(), content],
            |row| row.get(0),
        )
        .optional()
        .map(Option::unwrap_or_default)
        .map_err(|error| storage(error.to_string()))
}

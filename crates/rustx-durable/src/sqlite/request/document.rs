//! Frozen request bindings written with their request-start fact.

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use rustx_types::runtime::identity::{ConversationId, MessageId, RequestId};
use serde::Serialize;
use serde_json::value::RawValue;

use super::snapshot::stored_snapshot_digest;
use crate::model::snapshot::RequestSnapshot;
use crate::records::documents::create_document_base;
use crate::sqlite::{ConversationStoreError, manifest, observation_request_summary, storage};

pub(crate) const REQUEST: &str = "request";

#[derive(Serialize)]
struct RequestDocument<'a> {
    snapshot: &'a RawValue,
    input_root: Option<manifest::NodeRef>,
    manifest_digest: String,
    predecessor: Option<String>,
    retry_message_id: Option<&'a MessageId>,
    summary: crate::observation::RequestReadSummary,
}

pub(crate) fn freeze(
    transaction: &Transaction<'_>,
    conversation: &ConversationId,
    start: u64,
    snapshot: &RequestSnapshot,
    json: &str,
    input_root: Option<manifest::NodeRef>,
    retry_message_id: Option<&MessageId>,
) -> Result<String, ConversationStoreError> {
    let predecessor = transaction
        .query_row(
            "SELECT key FROM document_revisions WHERE kind='request' ORDER BY position DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage(error.to_string()))?;
    let document = RequestDocument {
        snapshot: serde_json::from_str(json).map_err(|error| storage(error.to_string()))?,
        input_root,
        manifest_digest: stored_snapshot_digest(json, input_root),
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
        Some(start),
        &content,
    )?;
    Ok(content)
}

pub(crate) fn position(
    connection: &Connection,
    request: &RequestId,
) -> Result<Option<u64>, ConversationStoreError> {
    connection
        .query_row(
            "SELECT position FROM document_revisions WHERE kind='request' AND key=?1
             AND scope=(SELECT conversation_id FROM rustx_store WHERE id=1)",
            [request.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage(error.to_string()))
}

pub(crate) fn matches(
    connection: &Connection,
    request: &RequestId,
    content: &str,
) -> Result<bool, ConversationStoreError> {
    connection
        .query_row(
            "SELECT content=?2 FROM document_revisions WHERE kind='request' AND key=?1
             AND scope=(SELECT conversation_id FROM rustx_store WHERE id=1)",
            params![request.as_str(), content],
            |row| row.get(0),
        )
        .optional()
        .map(Option::unwrap_or_default)
        .map_err(|error| storage(error.to_string()))
}

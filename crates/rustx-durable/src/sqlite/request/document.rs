use rusqlite::{Connection, OptionalExtension, Transaction, params};
use rustx_types::model::images::{ResolvedImages, preserves_frozen_bindings};
use rustx_types::model::projected::{
    FrozenModelInput, ProjectedMessage, ProjectedUserKind, SemanticTransformation,
};
use rustx_types::model::selected_input::{InputNode, SelectedInputManifest};
use rustx_types::runtime::identity::{MessageId, RequestId};
use serde::Serialize;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::sync::Arc;

use super::configuration::StoredConfiguration;
use super::snapshot::stored_snapshot_digest;
use crate::model::snapshot::RequestSnapshot;
use crate::observation::trace::{
    TraceCompactionAdoption, TraceIndependentInputReason, TraceRequestInputRelation,
};
use crate::records::documents::create_document_base;
use crate::sqlite::statements::FixedStatements;
use crate::sqlite::{
    ConnectionOwner, ConversationStoreError, observation_request_summary, projection, sqlite_error,
    storage,
};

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

#[derive(PartialEq, Eq)]
struct InputHeaders {
    prompt: [u8; 32],
    catalog: String,
    response_schema: Option<[u8; 32]>,
}

pub(in crate::sqlite) struct CommittedInput {
    sequence: u64,
    request_id: RequestId,
    root: Option<Arc<InputNode>>,
    images: ResolvedImages,
    headers: InputHeaders,
}

impl CommittedInput {
    pub(super) fn publish(self, owner: &ConnectionOwner) {
        let old = {
            let mut slot = owner.available.lock().expect("connection slot");
            if slot
                .primary_input
                .as_ref()
                .is_none_or(|previous| self.sequence > previous.sequence)
            {
                slot.primary_input.replace(Arc::new(self))
            } else {
                None
            }
        };
        drop(old);
    }
}

fn input_relation(
    snapshot: &RequestSnapshot,
    headers: &InputHeaders,
    predecessor: Option<&str>,
    cached: Option<&CommittedInput>,
) -> TraceRequestInputRelation {
    use TraceIndependentInputReason::{First, HeaderChanged, InputShortened, Unconfirmed};
    use TraceRequestInputRelation::{Append, Independent, Reuse};

    let Some(request_id) = predecessor else {
        return Independent { reason: First };
    };
    let Some(previous) = cached.filter(|prior| prior.request_id.as_str() == request_id) else {
        return Independent {
            reason: Unconfirmed,
        };
    };
    if *headers != previous.headers {
        return Independent {
            reason: HeaderChanged,
        };
    }
    let count = previous.root.as_ref().map_or(0, |root| root.count);
    if snapshot.input.len() < count {
        return Independent {
            reason: InputShortened,
        };
    }
    if !preserves_frozen_bindings(&previous.images, &snapshot.images, previous.root.as_deref())
        || !snapshot.input.shares_frozen_prefix(previous.root.as_ref())
    {
        return Independent {
            reason: Unconfirmed,
        };
    }
    if snapshot.input.len() == count {
        Reuse
    } else {
        Append {
            start_ordinal: u32::try_from(count).expect("bounded request input"),
        }
    }
}

fn compaction_adoption(
    connection: &Connection,
    snapshot: &RequestSnapshot,
    has_predecessor: bool,
    start_sequence: u64,
) -> Option<TraceCompactionAdoption> {
    let checkpoint = snapshot.history_cut.checkpoint_id.as_ref()?;
    let Some(FrozenModelInput::Derived(summary)) = snapshot.input.get(0) else {
        return None;
    };
    if !matches!(
        &summary.message,
        ProjectedMessage::User {
            kind: ProjectedUserKind::CompactionContext,
            ..
        }
    ) || summary.transformations.as_slice() != [SemanticTransformation::Summary]
        || !crate::observation::trace::identity_fits(checkpoint.as_str())
    {
        return None;
    }
    let activation =
        projection::eligibility_header(connection, snapshot.history_cut.activation.0).ok()?;
    if activation.checkpoint != checkpoint.as_str() || activation.journal >= start_sequence {
        return None;
    }
    if has_predecessor {
        let already_used: bool = connection.query_row_cached(
            "SELECT EXISTS(SELECT 1 FROM entries INDEXED BY entries_journal_primary_request_kind_idx
             WHERE conversation_id=rustx_conversation_row() AND event_owner_kind='agent'
               AND event_kind='model_request_started' AND wire_sequence>?1)",
            [activation.journal],
            |row| row.get(0),
        ).ok()?;
        if already_used {
            return None;
        }
    }
    Some(TraceCompactionAdoption {
        checkpoint_id: checkpoint.clone(),
        summary_ordinal: 0,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn freeze(
    transaction: &Transaction<'_>,
    store: &crate::sqlite::SqliteConversationStore,
    start_position: u64,
    start_sequence: u64,
    snapshot: &RequestSnapshot,
    configuration: &StoredConfiguration,
    input: &str,
    retry_message_id: Option<&MessageId>,
) -> Result<(String, CommittedInput), ConversationStoreError> {
    let predecessor: Option<String> = transaction
        .query_row_cached(
            "SELECT event_request_id FROM entries INDEXED BY entries_journal_primary_request_kind_idx
             WHERE conversation_id=rustx_conversation_row() AND event_owner_kind='agent'
               AND event_kind='model_request_started' ORDER BY wire_sequence DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    let cached = store
        .conn
        .available
        .lock()
        .expect("connection slot")
        .primary_input
        .clone();
    let headers = InputHeaders {
        prompt: Sha256::digest(snapshot.effective_system_prompt.as_bytes()).into(),
        catalog: configuration.documents.catalog_digest().to_owned(),
        response_schema: configuration.schema_digest,
    };
    let relation = input_relation(
        snapshot,
        &headers,
        predecessor.as_deref(),
        cached.as_deref(),
    );
    let adoption =
        compaction_adoption(transaction, snapshot, predecessor.is_some(), start_sequence);
    let summary =
        observation_request_summary::summarize(snapshot, headers.prompt, relation, adoption)?;
    let json = &configuration.json;
    let input_digest = {
        #[cfg(any(test, feature = "test-hooks"))]
        let _stage = crate::sqlite::query_work::time_stage("hash_input");
        input_digest(input)
    };
    let document = RequestDocument {
        snapshot: serde_json::from_str(json).map_err(|error| storage(error.to_string()))?,
        input: serde_json::from_str(input).map_err(|error| storage(error.to_string()))?,
        manifest_digest: stored_snapshot_digest(json, &input_digest),
        input_digest,
        predecessor,
        retry_message_id,
        summary,
    };
    let content = serde_json::to_string(&document).map_err(|error| storage(error.to_string()))?;
    #[cfg(any(test, feature = "test-hooks"))]
    let _stage = crate::sqlite::query_work::time_stage("save_request");
    create_document_base(
        transaction,
        store.conversation_id.as_str(),
        REQUEST,
        snapshot.request_id.as_str(),
        Some(start_position),
        &content,
    )?;
    Ok((
        content,
        CommittedInput {
            sequence: start_sequence,
            request_id: snapshot.request_id.clone(),
            root: snapshot.input.root.clone(),
            images: snapshot.images.clone(),
            headers,
        },
    ))
}

#[cfg(test)]
#[path = "input_relation_tests.rs"]
mod tests;

pub(super) fn encode_input(snapshot: &RequestSnapshot) -> Result<String, ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    let _stage = crate::sqlite::query_work::time_stage("encode_input");
    if snapshot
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
                         THEN content->'$.input' END
             FROM addressed_revisions WHERE kind='request' AND key=?1
               AND scope=rustx_conversation_row()",
            params![request.as_str(), max_bytes],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))?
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
    #[cfg(any(test, feature = "test-hooks"))]
    let _probe = crate::sqlite::start_probe::activate(
        request.as_str(),
        crate::sqlite::AuxiliaryStartProbe::RequestPosition,
    );
    connection
        .query_row(
            "SELECT position FROM addressed_revisions WHERE kind='request' AND key=?1
             AND scope=rustx_conversation_row()",
            [request.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))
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
        .map_err(|error| sqlite_error(&error, error.to_string()))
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
        .map_err(|error| sqlite_error(&error, error.to_string()))
}

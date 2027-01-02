use rusqlite::{Connection, OptionalExtension};
use rustx_identity::RequestId;
use rustx_model::images::{ResolvedImages, preserves_frozen_bindings};
use rustx_model::projected::{
    FrozenModelInput, ProjectedMessage, ProjectedUserKind, SemanticTransformation,
};
use rustx_model::selected_input::InputNode;
use serde::Serialize;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::sync::Arc;

use super::snapshot::stored_snapshot_digest;
use super::{configuration, input};
use crate::model::snapshot::RequestSnapshot;
use crate::observation::trace::{
    TraceCompactionAdoption, TraceIndependentInputReason, TraceRequestInputRelation,
};
use crate::records::documents::create_request_document_base;
use crate::sqlite::projection::SelectionVersion;
use crate::sqlite::statements::FixedStatements;
use crate::sqlite::{
    ConnectionOwner, StoreError, observation_request_summary, projection, sqlite_error, storage,
};

#[derive(Serialize)]
struct RequestDocument<'a> {
    snapshot: &'a RawValue,
    input: &'a RawValue,
    input_digest: String,
    manifest_digest: String,
    predecessor: Option<&'a str>,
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
    prompt_digest: String,
    version: Option<SelectionVersion>,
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
            "SELECT EXISTS(SELECT 1 FROM event_refs
             WHERE conversation_id=rustx_conversation_row() AND scope_kind=3 AND ref_key=''
               AND kind_code=3 AND wire_sequence>?1)",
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
    transaction: &crate::sqlite::WriteTx<'_, '_>,
    store: &crate::Session,
    start_position: u64,
    start_sequence: u64,
    snapshot: &RequestSnapshot,
    version: Option<SelectionVersion>,
    predecessor: Option<&str>,
    input: &input::Encoded,
) -> Result<CommittedInput, StoreError> {
    let cached = store
        .conn
        .available
        .lock()
        .expect("connection slot")
        .primary_input
        .clone();
    let known = cached
        .as_deref()
        .filter(|prev| prev.version == version && store.conn.unchanged(version))
        .map(|prev| (prev.prompt_digest.as_str(), prev.headers.catalog.as_str()));
    let configuration = configuration::persist(
        transaction,
        store.conversation_id.as_str(),
        snapshot,
        input.bytes,
        known,
    )?;
    let input = &input.json;
    let headers = InputHeaders {
        prompt: Sha256::digest(snapshot.effective_system_prompt.as_bytes()).into(),
        catalog: configuration.catalog_digest,
        response_schema: configuration.schema_digest,
    };
    let relation = input_relation(snapshot, &headers, predecessor, cached.as_deref());
    let adoption =
        compaction_adoption(transaction, snapshot, predecessor.is_some(), start_sequence);
    let summary =
        observation_request_summary::summarize(snapshot, headers.prompt, relation, adoption)?;
    transaction.for_view(|view| view.request(start_sequence, &summary));
    let json = &configuration.json;
    let input_digest = {
        #[cfg(any(test, feature = "test-hooks"))]
        let _stage = crate::sqlite::query_work::time_stage("hash_input");
        format!("{:x}", Sha256::digest(input.as_bytes()))
    };
    let catalog_digest = headers.catalog.clone();
    let document = RequestDocument {
        snapshot: serde_json::from_str(json).map_err(|error| storage(error.to_string()))?,
        input: serde_json::from_str(input).map_err(|error| storage(error.to_string()))?,
        manifest_digest: stored_snapshot_digest(json, &input_digest),
        input_digest,
        predecessor,
        summary,
    };
    let content = serde_json::to_string(&document).map_err(|error| storage(error.to_string()))?;
    #[cfg(any(test, feature = "test-hooks"))]
    let _stage = crate::sqlite::query_work::time_stage("save_request");
    create_request_document_base(
        transaction,
        store.conversation_id.as_str(),
        snapshot.request_id.as_str(),
        start_position,
        snapshot.identity.retry_number,
        snapshot.provisional_message_id.as_str(),
        predecessor,
        &catalog_digest,
        &content,
    )?;
    Ok(CommittedInput {
        sequence: start_sequence,
        request_id: snapshot.request_id.clone(),
        root: snapshot.input.root.clone(),
        images: snapshot.images.clone(),
        headers,
        prompt_digest: configuration.prompt_digest,
        version,
    })
}

#[cfg(test)]
#[path = "input_relation_tests.rs"]
mod tests;

pub(crate) fn position(
    connection: &Connection,
    request: &RequestId,
) -> Result<Option<u64>, StoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    let _probe = crate::sqlite::start_probe::activate(
        request.as_str(),
        crate::sqlite::AuxiliaryStartProbe::RequestPosition,
    );
    connection
        .query_row(
            "SELECT position FROM documents WHERE kind='request' AND key=?1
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
) -> Result<Option<u64>, StoreError> {
    connection
        .query_row_cached(
            "SELECT e.wire_sequence FROM documents r CROSS JOIN entries e
              ON e.id=r.position AND e.conversation_id=r.scope
             WHERE r.kind='request' AND r.key=?1 AND r.scope=rustx_conversation_row()",
            [request.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map(Option::flatten)
        .map_err(|error| sqlite_error(&error, error.to_string()))
}

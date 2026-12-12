//! Frozen Workflow definitions and their run bindings in the document store.

use rusqlite::{Connection, Transaction};
use rustx_types::runtime::identity::ConversationId;
use rustx_types::runtime::workflow::{WorkflowPolicy, WorkflowRunId};
use rustx_workflow::workflow_file::WorkflowFileDocument;

use super::{ConversationStoreError, storage};
use crate::records::documents::{
    create_document_base, live_revision, read_document as read_record, read_positioned_document,
};
use crate::workflow::snapshot::{
    WorkflowRunDefinitionSnapshot, WorkflowRunSnapshotHeader, encode_snapshot_document,
    program_digest, sha256_hex,
};

const DEFINITION: &str = "workflow-definition";
const RUN: &str = "workflow-run";

/// Keep the authority evidence separate from the transferable authored document.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RunBinding {
    header: WorkflowRunSnapshotHeader,
    pub(super) policy: WorkflowPolicy,
}

pub(super) fn publish_in_tx(
    tx: &Transaction<'_>,
    conversation_id: &ConversationId,
    sequence: u64,
    run_id: &WorkflowRunId,
    snapshot: &WorkflowRunDefinitionSnapshot,
) -> Result<(), ConversationStoreError> {
    let scope = conversation_id.as_str();
    let (bytes, sha256, snapshot_digest) =
        encode_snapshot_document(snapshot).map_err(ConversationStoreError::InvalidReference)?;
    if live_revision(tx, scope, DEFINITION, &snapshot_digest)?.is_none() {
        let content = std::str::from_utf8(&bytes).map_err(|error| storage(error.to_string()))?;
        create_document_base(
            tx,
            scope,
            DEFINITION,
            &snapshot_digest,
            Some(sequence),
            content,
        )?;
    }

    let header = WorkflowRunSnapshotHeader {
        run_id: run_id.clone(),
        workflow_id: snapshot.workflow_id.clone(),
        program_digest: snapshot.program_digest.clone(),
        source_revision: snapshot.source_revision.clone(),
        snapshot_digest,
        has_source_presentation: snapshot.has_source_presentation,
        byte_length: bytes.len() as u64,
        sha256,
    };
    let binding = serde_json::to_string(&RunBinding {
        header,
        policy: snapshot.policy,
    })
    .map_err(|error| storage(error.to_string()))?;
    create_document_base(tx, scope, RUN, &run_key(run_id)?, Some(sequence), &binding)?;
    Ok(())
}

pub(super) fn verify_idempotent_binding(
    tx: &Transaction<'_>,
    conversation_id: &ConversationId,
    sequence: u64,
    run_id: &WorkflowRunId,
    snapshot: &WorkflowRunDefinitionSnapshot,
) -> Result<(), ConversationStoreError> {
    let (_, _, digest) =
        encode_snapshot_document(snapshot).map_err(ConversationStoreError::InvalidReference)?;
    let binding = read_binding(tx, conversation_id, sequence, run_id)?;
    if binding.is_none_or(|saved| {
        saved.header.snapshot_digest != digest || saved.policy != snapshot.policy
    }) {
        return Err(ConversationStoreError::TerminalViolation(
            "WorkflowStarted retry conflicts with its bound definition snapshot".into(),
        ));
    }
    Ok(())
}

pub(super) fn read_header(
    connection: &Connection,
    conversation_id: &ConversationId,
    through: u64,
    run_id: &WorkflowRunId,
) -> Result<Option<WorkflowRunSnapshotHeader>, ConversationStoreError> {
    Ok(read_binding(connection, conversation_id, through, run_id)?.map(|binding| binding.header))
}

pub(super) fn read_binding(
    connection: &Connection,
    conversation_id: &ConversationId,
    through: u64,
    run_id: &WorkflowRunId,
) -> Result<Option<RunBinding>, ConversationStoreError> {
    if &run_id.conversation_id != conversation_id {
        return Err(ConversationStoreError::InvalidReference(
            "workflow run belongs to another conversation".into(),
        ));
    }
    read_positioned_document(
        connection,
        conversation_id.as_str(),
        RUN,
        &run_key(run_id)?,
        through,
    )?
    .map(|binding| serde_json::from_str(&binding).map_err(|error| storage(error.to_string())))
    .transpose()
}

pub(super) fn read_document(
    connection: &Connection,
    conversation_id: &ConversationId,
    through: u64,
    run_id: &WorkflowRunId,
) -> Result<Option<(WorkflowRunSnapshotHeader, WorkflowFileDocument)>, ConversationStoreError> {
    let Some(RunBinding { header, policy }) =
        read_binding(connection, conversation_id, through, run_id)?
    else {
        return Ok(None);
    };
    let definition = read_record(
        connection,
        conversation_id.as_str(),
        DEFINITION,
        &header.snapshot_digest,
    )?
    .ok_or_else(|| storage("missing workflow definition document"))?;
    if sha256_hex(definition.content.as_bytes()) != header.sha256 {
        return Err(storage("workflow definition document hash mismatch"));
    }
    let document: WorkflowFileDocument =
        serde_json::from_str(&definition.content).map_err(|error| storage(error.to_string()))?;
    if program_digest(&document.definition, policy) != header.program_digest {
        return Err(storage(
            "workflow definition policy or program digest mismatch",
        ));
    }
    Ok(Some((header, document)))
}

fn run_key(run_id: &WorkflowRunId) -> Result<String, ConversationStoreError> {
    serde_json::to_string(run_id).map_err(|error| storage(error.to_string()))
}

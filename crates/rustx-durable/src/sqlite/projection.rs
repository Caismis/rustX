//! The checkpoint transaction is the sole historical projection mutation boundary.

mod coverage;
mod store;
use super::{
    Connection, ConversationStoreError, OptionalExtension, Transaction, decode, encode,
    nonnegative, params, seq_to_i64, sqlite_error, storage,
};
use crate::context_resources::{JournalFrontier, LedgerFrontier, ResourceLimits};
use crate::observation::NativeObservationBatch;
use crate::projection::{
    ProjectionCheckpoint, ProjectionCommitInput, ProjectionCommitReceipt, ProjectionOwner,
};
use crate::sqlite::statements::FixedStatements;
use rustx_types::context::checkpoint::{
    CheckpointCandidate, CheckpointMessage, OriginActivation, ProjectionActivation,
    ProjectionActivationId, compile_checkpoint,
};
use rustx_types::events::types::{EphemeralObservation, RuntimeEvent, RuntimeEventEnvelope};
use rustx_types::runtime::identity::{
    AttemptId, CheckpointId, CompactionOperationId, ConversationId, EventId,
};
use sha2::{Digest, Sha256};
use std::sync::Arc;

fn invalid(message: impl Into<String>) -> ConversationStoreError {
    ConversationStoreError::InvalidReference(message.into())
}
fn digest(bytes: &str) -> String {
    format!("{:x}", Sha256::digest(bytes.as_bytes()))
}

// One seek per closed lifecycle kind, including the no-match case. A backwards
// Journal scan is unbounded after a long non-lifecycle tail (or an empty owner).
pub const OWNER_KIND_SQL: &str = concat!(
    "SELECT wire_sequence FROM entries INDEXED BY entries_journal_kind_idx WHERE conversation_id=rustx_conversation_row() AND ",
    "event_kind_key",
    "=?1 AND wire_sequence IS NOT NULL ORDER BY wire_sequence DESC LIMIT 1"
);

pub fn owner(
    connection: &Connection,
    expected: Option<&AttemptId>,
) -> Result<ProjectionOwner, ConversationStoreError> {
    let mut last: Option<i64> = None;
    let mut statement = connection
        .prepare_cached(OWNER_KIND_SQL)
        .map_err(|e| storage(e.to_string()))?;
    for kind in [
        "attempt_started",
        "attempt_completed",
        "attempt_failed",
        "attempt_cancelled",
        "attempt_timed_out",
        "attempt_limit_exceeded",
    ] {
        let candidate: Option<i64> = statement
            .query_row([super::event_kind_key::parameter(kind)], |row| row.get(0))
            .optional()
            .map_err(|e| storage(e.to_string()))?;
        last = last.max(candidate);
    }
    let (transition_sequence, active) = match last {
        None => (0, None),
        Some(sequence) => {
            // Read only the winner's body; old terminal diagnostics may be large.
            let json: String = connection
                .query_row_cached(
                    "SELECT event_json FROM conversation_entries WHERE wire_sequence=?1",
                    [sequence],
                    |row| row.get(0),
                )
                .map_err(|e| storage(e.to_string()))?;
            let event: RuntimeEventEnvelope = decode(&json, "projection execution fence")?;
            let active = match event.event {
                RuntimeEvent::AttemptStarted { attempt_id } => Some(attempt_id),
                _ => None,
            };
            (nonnegative(sequence, "execution fence")?, active)
        }
    };
    if active.as_ref() != expected {
        return Err(invalid("projection execution owner changed"));
    }
    Ok(ProjectionOwner {
        attempt_id: active,
        transition_sequence,
    })
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    pub static FINGERPRINT_MATERIALIZATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub static CANDIDATE_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_candidate_decodes() -> usize {
    CANDIDATE_DECODES.with(|n| n.replace(0))
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static METADATA_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_metadata_decodes() -> usize {
    METADATA_DECODES.with(|n| n.replace(0))
}

/// SQL admits only the fixed lowercase SHA-256 encoding before this owned read.
fn admitted_fingerprint(
    row: &rusqlite::Row<'_>,
    column: usize,
) -> rusqlite::Result<Option<String>> {
    let value: Option<String> = row.get(column)?;
    #[cfg(any(test, feature = "test-hooks"))]
    if value.is_some() {
        FINGERPRINT_MATERIALIZATIONS.with(|n| n.set(n.get() + 1));
    }
    Ok(value)
}

fn candidate(
    connection: &Connection,
    id: &CheckpointId,
) -> Result<
    (
        CheckpointCandidate,
        String,
        Option<rustx_types::context::occupancy::ContextOccupancy>,
    ),
    ConversationStoreError,
> {
    let row: Option<(Option<String>, Option<String>, Option<String>)> = connection.query_row(
        "SELECT CASE WHEN octet_length(candidate_fingerprint)=64 THEN CASE WHEN typeof(candidate_fingerprint)='text' AND length(candidate_fingerprint)=64 AND candidate_fingerprint NOT GLOB '*[^0-9a-f]*' THEN candidate_fingerprint END END,CASE WHEN octet_length(candidate_json)<=8388608 THEN candidate_json END,CASE WHEN octet_length(occupancy_json)<=1048576 THEN occupancy_json END FROM checkpoint_documents WHERE checkpoint_id=?1 AND scope=rustx_conversation_row()", [id.as_str()], |row| {
            let fingerprint = admitted_fingerprint(row, 0)?;
            Ok((fingerprint, row.get(1)?, row.get(2)?))
        })
        .optional().map_err(|e| storage(e.to_string()))?;
    let (fingerprint, json, occupancy) =
        row.ok_or_else(|| invalid(format!("missing checkpoint {id}")))?;
    let fingerprint =
        fingerprint.ok_or_else(|| invalid("invalid checkpoint fingerprint encoding"))?;
    let json = json.ok_or_else(|| invalid("oversized checkpoint"))?;
    let occupancy = occupancy.ok_or_else(|| invalid("oversized checkpoint occupancy"))?;
    #[cfg(any(test, feature = "test-hooks"))]
    CANDIDATE_DECODES.with(|n| n.set(n.get() + 1));
    let value: CheckpointCandidate = decode(&json, "checkpoint content")?;
    value.validate_budget()?;
    if value.checkpoint_id != *id || value.fingerprint() != fingerprint {
        return Err(invalid("corrupted checkpoint content"));
    }
    Ok((
        value,
        fingerprint,
        decode(&occupancy, "checkpoint occupancy")?,
    ))
}

/// Small immutable publication coordinates, committed with the activation.
/// Integrity covers these coordinates independently of activation payload bytes.
pub struct EligibilityHeader {
    id: u64,
    pub(super) checkpoint: String,
    ledger: u64,
    pub journal: u64,
    pub installation: Option<String>,
}
pub fn header_digest(header: &EligibilityHeader) -> Result<String, ConversationStoreError> {
    Ok(digest(&encode(
        &(
            header.id,
            &header.checkpoint,
            header.ledger,
            header.journal,
            &header.installation,
        ),
        "projection eligibility header",
    )?))
}
#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static HEADER_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ACTIVATION_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_header_work() -> (usize, usize) {
    (
        HEADER_READS.with(|n| n.replace(0)),
        ACTIVATION_DECODES.with(|n| n.replace(0)),
    )
}
pub fn eligibility_header(
    connection: &Connection,
    id: u64,
) -> Result<EligibilityHeader, ConversationStoreError> {
    type Row = (
        Option<String>,
        u64,
        u64,
        Option<String>,
        bool,
        Option<String>,
    );
    #[cfg(any(test, feature = "test-hooks"))]
    HEADER_READS.with(|n| n.set(n.get() + 1));
    let row: Option<Row> = connection.query_row(
        "SELECT CASE WHEN octet_length(checkpoint_id)<=1024 THEN checkpoint_id END,ledger_frontier,visible_journal,CASE WHEN octet_length(installation_id)<=1024 THEN installation_id END,installation_id IS NOT NULL,CASE WHEN octet_length(header_digest)=64 THEN header_digest END FROM checkpoint_heads WHERE activation=?1",
        [seq_to_i64(id)?], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)),
    ).optional().map_err(|e| sqlite_error(&e, e.to_string()))?;
    let (checkpoint, ledger, journal, installation, installed, integrity) =
        row.ok_or_else(|| invalid("missing historical projection predecessor"))?;
    let header = EligibilityHeader {
        id,
        checkpoint: checkpoint
            .ok_or_else(|| invalid("oversized projection checkpoint identity"))?,
        ledger,
        journal,
        installation,
    };
    if id == 0
        || header.checkpoint.is_empty()
        || installed != header.installation.is_some()
        || (installed && journal != 0)
        || (!installed && journal == 0)
        || Some(header_digest(&header)?) != integrity
    {
        return Err(invalid("corrupted projection eligibility header"));
    }
    Ok(header)
}
#[derive(serde::Serialize)]
struct HeadRecord<'a> {
    activation: &'a ProjectionActivation,
    activation_digest: String,
    header_digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    operation_fingerprint: Option<&'a str>,
}

pub(super) fn encode_head(
    activation: &ProjectionActivation,
    operation_fingerprint: &str,
) -> Result<String, ConversationStoreError> {
    let mut record = head_record(activation)?;
    record.operation_fingerprint = Some(operation_fingerprint);
    encode(&record, "checkpoint head")
}

fn head_record(
    activation: &ProjectionActivation,
) -> Result<HeadRecord<'_>, ConversationStoreError> {
    if activation.checkpoint_id.as_str().len() > 1024
        || activation
            .destination_installation
            .as_ref()
            .is_some_and(|id| id.as_str().len() > 1024)
    {
        return Err(invalid("projection header identity exceeds bound"));
    }
    let header = EligibilityHeader {
        id: activation.activation.0,
        checkpoint: activation.checkpoint_id.to_string(),
        ledger: activation.ledger.0,
        journal: if activation.destination_installation.is_some() {
            0
        } else {
            activation.origin.completed_journal.0
        },
        installation: activation
            .destination_installation
            .as_ref()
            .map(ToString::to_string),
    };
    let json = encode(activation, "projection activation")?;
    Ok(HeadRecord {
        activation,
        activation_digest: digest(&json),
        header_digest: header_digest(&header)?,
        operation_fingerprint: None,
    })
}

fn covered_position(
    connection: &Connection,
    base: LedgerFrontier,
) -> Result<u64, ConversationStoreError> {
    if base.0 == 0 {
        return Ok(0);
    }
    connection
        .query_row_cached(
            "SELECT position FROM conversation_entries WHERE message_ordinal=?1",
            [base.0],
            |row| row.get(0),
        )
        .map_err(|error| sqlite_error(&error, error.to_string()))
}

fn store_checkpoint(
    transaction: &Transaction<'_>,
    scope: &ConversationId,
    candidate: &CheckpointCandidate,
    fingerprint: &str,
    occupancy: Option<&rustx_types::context::occupancy::ContextOccupancy>,
) -> Result<(), ConversationStoreError> {
    #[derive(serde::Serialize)]
    struct Content<'a> {
        candidate: &'a CheckpointCandidate,
        fingerprint: &'a str,
        occupancy: Option<&'a rustx_types::context::occupancy::ContextOccupancy>,
    }
    let document = encode(
        &Content {
            candidate,
            fingerprint,
            occupancy,
        },
        "checkpoint",
    )?;
    let position = transaction
        .query_row_cached("SELECT coalesce(max(id),0)+1 FROM entries", [], |row| {
            row.get(0)
        })
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    crate::records::documents::create_document_base(
        transaction,
        scope.as_str(),
        "checkpoint",
        candidate.checkpoint_id.as_str(),
        Some(position),
        &document,
    )?;
    Ok(())
}
fn inherited_count_digest(history: &str, count: u64) -> String {
    digest(&format!(
        "rustx-installed-projection-prefix\n{history}\n{count}"
    ))
}
fn inherited_count(connection: &Connection) -> Result<u64, ConversationStoreError> {
    #[derive(serde::Deserialize)]
    struct Boundary {
        history_digest: String,
        projection_count: u64,
        projection_digest: String,
    }

    let (initialized, seed): (bool, Option<String>) = connection
        .query_row_cached(
            "SELECT record->>'$.initialized',record->'$.seed' FROM conversations WHERE rowid=rustx_conversation_row()",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| sqlite_error(&e, e.to_string()))?;
    if initialized && seed.as_deref() == Some(super::canonical::EMPTY_SEED) {
        return Ok(0);
    }
    let Some(seed) = seed else {
        return Ok(0);
    };
    let boundary: Boundary = super::decode(&seed, "installed projection boundary")?;
    if boundary.history_digest.len() != 64 {
        return Err(invalid("invalid installed history digest"));
    }
    if boundary.projection_digest
        != inherited_count_digest(&boundary.history_digest, boundary.projection_count)
    {
        return Err(invalid("corrupted installed projection boundary"));
    }
    Ok(boundary.projection_count)
}
// These exact guarded expressions are shared by the original-JSON covering
// index and the reader; no observation layout becomes semantic authority.
// Keep numeric values as guarded expressions too: a naked json_extract can
// make SQLite fetch the original overflow body instead of its index value.
const COMPLETION_FIELDS: &str = "CASE WHEN typeof(json_extract(event_json,'$.conversation_id'))='text' AND octet_length(json_extract(event_json,'$.conversation_id'))<=128 THEN json_extract(event_json,'$.conversation_id') END,CASE WHEN typeof(json_extract(event_json,'$.event.activation_id'))='integer' THEN json_extract(event_json,'$.event.activation_id') END,CASE WHEN typeof(json_extract(event_json,'$.event.checkpoint_id'))='text' AND octet_length(json_extract(event_json,'$.event.checkpoint_id'))<=1024 THEN json_extract(event_json,'$.event.checkpoint_id') END,CASE WHEN typeof(json_extract(event_json,'$.event.generation'))='integer' THEN json_extract(event_json,'$.event.generation') END";
#[must_use]
pub fn completion_index_sql() -> String {
    format!(
        "CREATE INDEX IF NOT EXISTS entries_journal_projection_completion_idx ON entries(conversation_id,wire_sequence,{COMPLETION_FIELDS}) WHERE event_kind='compaction_completed'"
    )
}
#[must_use]
pub fn completion_query() -> &'static str {
    static QUERY: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
            "SELECT wire_sequence,{COMPLETION_FIELDS} FROM entries INDEXED BY entries_journal_projection_completion_idx WHERE conversation_id=rustx_conversation_row() AND event_kind='compaction_completed' AND wire_sequence<=?1 ORDER BY wire_sequence DESC LIMIT 1"
        )
    });
    &QUERY
}
struct CompletionEvidence {
    sequence: u64,
    conversation_id: ConversationId,
    activation_id: ProjectionActivationId,
    checkpoint_id: CheckpointId,
    generation: u64,
}
#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static COMPLETION_WORK: std::cell::Cell<(usize,usize)> = const {std::cell::Cell::new((0,0))}; }
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_completion_work() -> (usize, usize) {
    COMPLETION_WORK.with(|work| work.replace((0, 0)))
}
fn completion_at(
    connection: &Connection,
    through: u64,
) -> Result<Option<CompletionEvidence>, ConversationStoreError> {
    type Row = (u64, Option<String>, u64, Option<String>, u64);
    let row: Option<Row> = connection
        .query_row_cached(completion_query(), [seq_to_i64(through)?], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    row.map(|(sequence, scope, activation, checkpoint, generation)| {
        let scope = scope.ok_or_else(|| invalid("invalid projection completion scope"))?;
        let checkpoint =
            checkpoint.ok_or_else(|| invalid("oversized projection completion identity"))?;
        #[cfg(any(test, feature = "test-hooks"))]
        COMPLETION_WORK.with(|work| {
            let (rows, bytes) = work.get();
            work.set((rows + 1, bytes + scope.len() + checkpoint.len() + 32));
        });
        let local: bool = connection
            .query_row_cached(
                "SELECT key=?1 FROM conversations WHERE rowid=rustx_conversation_row()",
                [scope.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| sqlite_error(&error, error.to_string()))?;
        if !local || activation != generation || activation == 0 {
            return Err(invalid(
                "foreign or incompatible projection completion fact",
            ));
        }
        Ok(CompletionEvidence {
            sequence,
            conversation_id: ConversationId::parse(scope).map_err(invalid)?,
            activation_id: ProjectionActivationId(activation),
            checkpoint_id: CheckpointId::new(checkpoint),
            generation,
        })
    })
    .transpose()
}

/// The Journal and immutable installation count anchor visibility independently
/// of selector columns. Neither query reads future activation payloads.
fn journal_frontier(connection: &Connection, through: u64) -> Result<u64, ConversationStoreError> {
    journal_frontier_from_completion(connection, through, completion_at(connection, through)?)
}

fn journal_frontier_from_completion(
    connection: &Connection,
    through: u64,
    completion: Option<CompletionEvidence>,
) -> Result<u64, ConversationStoreError> {
    let inherited = inherited_count(connection)?;
    let id = if let Some(event) = completion {
        let activation_id = event.activation_id;
        let checkpoint_id = event.checkpoint_id;
        if activation_id.0 <= inherited || event.sequence > through {
            return Err(invalid("inconsistent local projection publication"));
        }
        let header = eligibility_header(connection, activation_id.0)?;
        if header.journal != event.sequence
            || header.installation.is_some()
            || header.checkpoint != checkpoint_id.as_str()
        {
            return Err(invalid(
                "projection selector disagrees with committed completion",
            ));
        }
        activation_id.0
    } else {
        inherited
    };
    if id > 0 {
        let header = eligibility_header(connection, id)?;
        if id <= inherited && (header.journal != 0 || header.installation.is_none()) {
            return Err(invalid(
                "projection selector disagrees with inherited installation",
            ));
        }
    }
    let last: u64 = connection
        .query_row_cached(
            "SELECT coalesce(max(activation),0) FROM checkpoint_heads",
            [],
            |r| r.get(0),
        )
        .map_err(|e| sqlite_error(&e, e.to_string()))?;
    if last > id {
        let next = eligibility_header(connection, id + 1)?;
        if next.journal <= through || next.installation.is_some() {
            return Err(invalid(
                "missing eligible projection completion or installation",
            ));
        }
    }
    Ok(id)
}
/// Monotone Ledger publication makes the eligible set one contiguous prefix.
/// Validate the indexed boundary and its successor, never the entire timeline.
pub fn selected_frontier(
    connection: &Connection,
    selection: Option<(LedgerFrontier, JournalFrontier, ProjectionActivationId)>,
) -> Result<u64, ConversationStoreError> {
    let (ledger, journal, activation) = selection.unwrap_or((
        LedgerFrontier(i64::MAX as u64),
        JournalFrontier(i64::MAX as u64),
        ProjectionActivationId(i64::MAX as u64),
    ));
    let journal_head = journal_frontier(connection, journal.0)?;
    let through = journal_head.min(activation.0);
    if through == 0 {
        return Ok(0);
    }
    let head = eligibility_header(connection, through)?;
    if head.ledger <= ledger.0 {
        return Ok(through);
    }
    let id: Option<u64> = connection.query_row(
        "SELECT activation FROM checkpoint_heads WHERE ledger_frontier<=?1 ORDER BY ledger_frontier DESC,activation DESC LIMIT 1",
        [seq_to_i64(ledger.0)?],|r|r.get(0),
    ).optional().map_err(|e| sqlite_error(&e, e.to_string()))?;
    let id = id.unwrap_or(0);
    if id >= through {
        return Err(invalid("nonmonotone projection Ledger eligibility"));
    }
    if id > 0 {
        eligibility_header(connection, id)?;
    }
    let next = eligibility_header(connection, id + 1)?;
    if next.ledger <= ledger.0 {
        return Err(invalid("hidden eligible projection predecessor"));
    }
    Ok(id)
}

pub fn validate_activation_boundary(
    connection: &Connection,
    id: ProjectionActivationId,
    ledger: LedgerFrontier,
    journal: JournalFrontier,
) -> Result<(), ConversationStoreError> {
    if id.0 > 0 && selected_frontier(connection, Some((ledger, journal, id)))? != id.0 {
        return Err(invalid("incompatible historical projection boundary"));
    }
    Ok(())
}

fn activation_content(
    connection: &Connection,
    id: ProjectionActivationId,
) -> Result<ProjectionActivation, ConversationStoreError> {
    let header = eligibility_header(connection, id.0)?;
    let (json,payload_digest): (Option<String>,Option<String>) = connection.query_row(
        "SELECT CASE WHEN octet_length(activation_json)<=1048576 THEN activation_json END,CASE WHEN octet_length(activation_digest)=64 THEN activation_digest END FROM checkpoint_heads WHERE activation=?1",[seq_to_i64(id.0)?],|r|Ok((r.get(0)?,r.get(1)?)),
    ).map_err(|e|storage(e.to_string()))?;
    let json = json.ok_or_else(|| invalid("oversized expected projection activation"))?;
    #[cfg(any(test, feature = "test-hooks"))]
    ACTIVATION_DECODES.with(|n| n.set(n.get() + 1));
    let activation: ProjectionActivation = decode(&json, "projection activation")?;
    if Some(digest(&json)) != payload_digest
        || activation.activation != id
        || activation.checkpoint_id.as_str() != header.checkpoint
        || activation.ledger.0 != header.ledger
        || activation
            .destination_installation
            .as_ref()
            .map(ToString::to_string)
            != header.installation
        || (header.installation.is_none()
            && activation.origin.completed_journal.0 != header.journal)
    {
        return Err(invalid("corrupted projection activation coordinates"));
    }
    Ok(activation)
}
pub fn activation_at(
    connection: &Connection,
    id: ProjectionActivationId,
) -> Result<ProjectionActivation, ConversationStoreError> {
    let activation = activation_content(connection, id)?;
    if activation.destination_installation.is_none() {
        let journal = activation.origin.completed_journal.0;
        let event = completion_at(connection, journal)?
            .ok_or_else(|| invalid("missing projection completion fact"))?;
        if event.sequence != journal
            || event.conversation_id != activation.origin.conversation_id
            || event.activation_id != id
            || event.checkpoint_id != activation.checkpoint_id
            || event.generation != id.0
        {
            return Err(invalid(
                "activation disagrees with committed completion fact",
            ));
        }
    } else if id.0 > inherited_count(connection)? {
        return Err(invalid("activation is outside immutable inherited prefix"));
    }
    Ok(activation)
}
fn activated(
    connection: &Connection,
    activation: u64,
) -> Result<ProjectionCheckpoint, ConversationStoreError> {
    let activation = activation_at(connection, ProjectionActivationId(activation))?;
    let (candidate, fingerprint, occupancy) = candidate(connection, &activation.checkpoint_id)?;
    let (position, covered, document): (u64, u64, u64) = connection
        .query_row_cached(
            "SELECT a.position,a.head,d.position FROM checkpoint_heads a JOIN checkpoint_documents d ON d.scope=a.conversation_id AND d.checkpoint_id=a.checkpoint_id WHERE a.activation=?1",
            [activation.activation.0],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    // The resource API still pages by message ordinal in this slice. Message
    // ordinals preserve entry order, so translating the covered position gives
    // the same exclusive lower bound without walking intervening Journal facts.
    if document > position
        || covered >= position
        || covered != covered_position(connection, candidate.base_frontier)?
    {
        return Err(invalid(
            "checkpoint head disagrees with its covered position",
        ));
    }
    Ok(ProjectionCheckpoint {
        candidate,
        fingerprint,
        activation,
        occupancy,
    })
}
fn first_activation(
    connection: &Connection,
    id: &CheckpointId,
) -> Result<Option<u64>, ConversationStoreError> {
    connection
        .query_row_cached(
            "SELECT a.activation FROM checkpoint_documents d JOIN checkpoint_heads a ON a.position=d.position AND a.conversation_id=d.scope WHERE d.checkpoint_id=?1 AND d.scope=rustx_conversation_row() AND a.checkpoint_id=d.checkpoint_id",
            [id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))
}

pub fn latest_activation(connection: &Connection) -> Result<u64, ConversationStoreError> {
    connection
        .query_row_cached(
            "SELECT coalesce(max(activation),0) FROM checkpoint_heads",
            [],
            |row| row.get(0),
        )
        .map_err(|error| sqlite_error(&error, error.to_string()))
}

pub fn head(
    connection: &Connection,
) -> Result<Option<ProjectionCheckpoint>, ConversationStoreError> {
    at_journal_cut(connection, i64::MAX as u64)
}

pub fn current_checkpoint_id(
    connection: &Connection,
) -> Result<Option<CheckpointId>, ConversationStoreError> {
    let id = journal_frontier(connection, i64::MAX as u64)?;
    if id == 0 {
        return Ok(None);
    }
    eligibility_header(connection, id).map(|header| Some(CheckpointId::new(header.checkpoint)))
}
pub fn checkpoint(
    connection: &Connection,
    id: &CheckpointId,
) -> Result<ProjectionCheckpoint, ConversationStoreError> {
    let activation = first_activation(connection, id)?
        .ok_or_else(|| invalid(format!("missing checkpoint {id}")))?;
    activated(connection, activation)
}
pub fn timeline(
    connection: &Connection,
    after: ProjectionActivationId,
    limit: usize,
) -> Result<Vec<ProjectionCheckpoint>, ConversationStoreError> {
    timeline_page(
        connection,
        after,
        limit,
        None,
        ResourceLimits::default().total_bytes,
    )
}

pub fn timeline_at_journal_cut(
    connection: &Connection,
    through: u64,
    after: ProjectionActivationId,
    limit: usize,
) -> Result<crate::projection::ProjectionTimelinePage, ConversationStoreError> {
    let frontier = selected_frontier(
        connection,
        Some((
            LedgerFrontier(i64::MAX as u64),
            JournalFrontier(through),
            ProjectionActivationId(i64::MAX as u64),
        )),
    )?;
    let records = timeline_prefix(
        connection,
        after,
        limit,
        frontier,
        ResourceLimits::default().total_bytes,
    )?;
    let next_activation = records
        .last()
        .map(|p| p.activation.activation)
        .filter(|last| last.0 < frontier);
    Ok(crate::projection::ProjectionTimelinePage {
        records,
        next_activation,
    })
}

pub fn timeline_page(
    connection: &Connection,
    after: ProjectionActivationId,
    limit: usize,
    selection: Option<(LedgerFrontier, JournalFrontier, ProjectionActivationId)>,
    budget: usize,
) -> Result<Vec<ProjectionCheckpoint>, ConversationStoreError> {
    let frontier = selected_frontier(connection, selection)?;
    timeline_prefix(connection, after, limit, frontier, budget)
}
pub fn timeline_prefix(
    connection: &Connection,
    after: ProjectionActivationId,
    limit: usize,
    frontier: u64,
    budget: usize,
) -> Result<Vec<ProjectionCheckpoint>, ConversationStoreError> {
    const ENVELOPE_BYTES: usize =
        b"{\"candidate\":,\"fingerprint\":\"\",\"activation\":,\"occupancy\":}".len();
    if limit == 0 || limit > 64 || budget > ResourceLimits::default().total_bytes {
        return Err(invalid("projection timeline page exceeds bound"));
    }
    let mut page = Vec::new();
    let mut remaining = budget;
    let end = after.0.saturating_add(limit as u64).min(frontier);
    for id in after.0.saturating_add(1)..=end {
        let header = eligibility_header(connection, id)?;
        let predecessor = if id > 1 {
            Some(eligibility_header(connection, id - 1)?)
        } else {
            None
        };
        if predecessor
            .as_ref()
            .is_some_and(|p| p.ledger > header.ledger || p.journal > header.journal)
        {
            return Err(invalid("nonmonotone projection predecessor coordinates"));
        }
        // Count the complete persisted record encoding, including field names,
        // punctuation and the quoted fingerprint. The writer stores compact
        // serde JSON; no body or second encoded copy is needed for admission.
        let (columns, first): (usize, bool) = connection.query_row("SELECT octet_length(candidate_json)+octet_length(candidate_fingerprint)+octet_length(activation_json)+octet_length(occupancy_json), a.position=p.position FROM checkpoint_heads a JOIN checkpoint_documents p ON a.checkpoint_id=p.checkpoint_id AND p.scope=a.conversation_id WHERE activation=?1",[seq_to_i64(id)?],|r|Ok((r.get(0)?,r.get(1)?))).map_err(|e|storage(e.to_string()))?;
        let bytes = columns
            .checked_add(ENVELOPE_BYTES)
            .ok_or_else(|| invalid("projection record byte overflow"))?;
        if bytes > remaining && !page.is_empty() {
            break;
        }
        if bytes > remaining {
            return Err(invalid(
                "projection timeline record exceeds materialization budget",
            ));
        }
        let value = activated(connection, id)?;
        if first
            && value
                .candidate
                .expected_head
                .as_ref()
                .map(CheckpointId::as_str)
                != predecessor.as_ref().map(|p| p.checkpoint.as_str())
        {
            return Err(invalid("missing historical projection predecessor"));
        }
        // Fail explicitly for a damaged noncanonical encoding; never use a
        // different representation for admission and cumulative deduction.
        if crate::context_resources::bounded_encoded_len(&value, bytes)? != bytes {
            return Err(invalid("inconsistent projection record encoding length"));
        }
        remaining -= bytes;
        page.push(value);
    }
    Ok(page)
}

fn completed_operation(
    connection: &Connection,
    id: &CompactionOperationId,
) -> Result<Option<(RuntimeEventEnvelope, ProjectionActivationId, String)>, ConversationStoreError>
{
    let row: Option<(Option<String>, Option<String>)> = connection.query_row_cached(
        "SELECT CASE WHEN octet_length(event_json)<=1048576 THEN event_json END,
                CASE WHEN octet_length(record->>'$.operation_fingerprint')=64 THEN record->>'$.operation_fingerprint' END
         FROM entries INDEXED BY entries_journal_compaction_operation_kind_idx
         WHERE conversation_id=rustx_conversation_row() AND event_operation_id=?1 AND event_kind='compaction_completed' ORDER BY wire_sequence DESC LIMIT 1",
        [id.as_str()], |row| Ok((row.get(0)?,row.get(1)?)),
    ).optional().map_err(|error| sqlite_error(&error, error.to_string()))?;
    row.map(|(json, fingerprint)| {
        let event: RuntimeEventEnvelope = decode(
            &json.ok_or_else(|| invalid("oversized compaction completion"))?,
            "compaction completion",
        )?;
        let RuntimeEvent::CompactionCompleted {
            operation_id,
            activation_id,
            generation,
            ..
        } = &event.event
        else {
            return Err(invalid("invalid compaction completion"));
        };
        if operation_id != id || activation_id.0 != *generation {
            return Err(invalid("compaction completion identity mismatch"));
        }
        let activation_id = *activation_id;
        let fingerprint =
            fingerprint.ok_or_else(|| invalid("missing compaction operation fingerprint"))?;
        Ok((event, activation_id, fingerprint))
    })
    .transpose()
}

pub fn receipt(
    connection: &Connection,
    id: &CompactionOperationId,
    fingerprint: &str,
) -> Result<Option<ProjectionCommitReceipt>, ConversationStoreError> {
    let Some((mut completed, activation_id, operation_fingerprint)) =
        completed_operation(connection, id)?
    else {
        return Ok(None);
    };
    if operation_fingerprint != fingerprint {
        return Err(invalid(
            "CompactionOperationId reused with different candidate",
        ));
    }
    let checkpoint = activated(connection, activation_id.0)?;
    completed.observation =
        super::projection_publication::read(connection, fingerprint, &completed)
            .ok()
            .flatten()
            .map(EphemeralObservation::new);
    Ok(Some(ProjectionCommitReceipt {
        newly_committed: false,
        operation_id: id.clone(),
        candidate_fingerprint: fingerprint.to_owned(),
        checkpoint,
        completed,
    }))
}

pub(super) fn restart_evidence(
    connection: &Connection,
    scope: &ConversationId,
    operation: &CompactionOperationId,
) -> Result<crate::projection::CompactionRestartEvidence, ConversationStoreError> {
    let accepted: Option<Option<u64>> = connection.query_row(
        "SELECT CASE WHEN typeof(json_extract(event_json,'$.event.accepted_fragments'))='integer' THEN json_extract(event_json,'$.event.accepted_fragments') END FROM entries INDEXED BY entries_journal_compaction_operation_kind_idx WHERE conversation_id=rustx_conversation_row() AND event_operation_id=?1 AND event_kind='compaction_chunk_accepted' ORDER BY wire_sequence DESC LIMIT 1",
        [operation.as_str()], |row| row.get(0),
    ).optional().map_err(|error| storage(error.to_string()))?;
    let accepted_fragments = match accepted {
        None => 0,
        Some(Some(value)) if (1..=256).contains(&value) => {
            u32::try_from(value).expect("bounded fragment count")
        }
        _ => return Err(invalid("invalid durable compaction fragment count")),
    };
    let committed =
        if let Some((completed, activation, _)) = completed_operation(connection, operation)? {
            let checkpoint = activated(connection, activation.0)?;
            if completed.conversation_id != *scope
                || checkpoint.activation.origin.completed_journal.0 != completed.sequence
            {
                return Err(invalid(
                    "compaction completion disagrees with its checkpoint",
                ));
            }
            true
        } else {
            false
        };
    Ok(crate::projection::CompactionRestartEvidence {
        committed,
        accepted_fragments,
    })
}

pub fn validate_dependencies(
    connection: &Connection,
    scope: &ConversationId,
    value: &CheckpointCandidate,
) -> Result<(), ConversationStoreError> {
    super::compaction_resources::validate(
        connection,
        scope,
        &value.read_cut,
        ResourceLimits::default(),
    )?;
    // Historical authority and current-head CAS are independent checks. The
    // candidate must name precisely the predecessor observed at its cut.
    let observed = activation_at_journal_cut(connection, value.read_cut.journal.0)?;
    if observed
        .as_ref()
        .map_or(ProjectionActivationId(0), |a| a.activation)
        != value.read_cut.projection_activation
        || observed.as_ref().map(|a| &a.checkpoint_id) != value.expected_head.as_ref()
    {
        return Err(invalid(
            "checkpoint predecessor disagrees with Resource Read Cut head",
        ));
    }
    validate_current_dependencies(connection, scope, value)?;
    compile_checkpoint(value, |source, body_required| {
        super::compaction_resources::dependency(
            connection,
            scope,
            &value.read_cut,
            source,
            body_required,
            ResourceLimits::default(),
        )
    })?;
    if let Some(metadata) = &value.summary_metadata {
        validate_summary_metadata(connection, scope, value, metadata)?;
    }
    Ok(())
}

fn validate_summary_metadata(
    connection: &Connection,
    scope: &ConversationId,
    value: &CheckpointCandidate,
    metadata: &rustx_types::message::types::CompactionSummaryMetadata,
) -> Result<(), ConversationStoreError> {
    let mut original_sources = std::collections::BTreeMap::new();
    let mut inherited = Vec::new();
    let mut parent_ids = std::collections::BTreeSet::new();
    let limits = ResourceLimits::default();
    let mut remaining_bytes = limits.total_bytes;
    let mut remaining_items = limits.total_items;
    for item in &value.items {
        if let CheckpointMessage::Derived(derived) = &item.message
            && derived
                .transformations
                .contains(&rustx_types::model::projected::SemanticTransformation::Summary)
        {
            for source in &derived.sources {
                original_sources.insert(source.message_id.clone(), source);
            }
            for source in &derived.checkpoint_sources {
                if !parent_ids.insert(source.checkpoint_id.clone()) {
                    continue;
                }
                let bytes: usize = connection.query_row("SELECT octet_length(candidate_json) FROM checkpoint_documents WHERE checkpoint_id=?1 AND scope=rustx_conversation_row()", [source.checkpoint_id.as_str()], |r| r.get(0)).map_err(|e| storage(e.to_string()))?;
                remaining_bytes = remaining_bytes
                    .checked_sub(bytes)
                    .ok_or_else(|| invalid("trusted metadata cumulative byte budget exceeded"))?;
                remaining_items = remaining_items
                    .checked_sub(1)
                    .ok_or_else(|| invalid("trusted metadata cumulative item budget exceeded"))?;
                // The immutable content digest was checked above. Read only
                // its trusted metadata, not retired Derived bodies or occupancy.
                let json: Option<String> = connection.query_row("SELECT json_extract(candidate_json,'$.summary_metadata') FROM checkpoint_documents WHERE checkpoint_id=?1 AND scope=rustx_conversation_row()", [source.checkpoint_id.as_str()], |r| r.get(0)).map_err(|e| storage(e.to_string()))?;
                if let Some(json) = json {
                    #[cfg(any(test, feature = "test-hooks"))]
                    METADATA_DECODES.with(|n| n.set(n.get() + 1));
                    inherited.push(decode::<
                        rustx_types::message::types::CompactionSummaryMetadata,
                    >(&json, "trusted inherited metadata")?);
                }
            }
        }
    }
    let mut read_files = Vec::new();
    let mut modified_files = Vec::new();
    for source in original_sources.into_values() {
        if remaining_bytes == 0 || remaining_items == 0 {
            return Err(invalid(
                "trusted metadata cumulative resource budget exceeded",
            ));
        }
        let page = super::compaction_resources::messages(
            connection,
            scope,
            &value.read_cut,
            LedgerFrontier(0),
            Some(std::slice::from_ref(&source.message_id)),
            ResourceLimits {
                page_bytes: limits.page_bytes.min(remaining_bytes),
                page_items: 1,
                ..limits
            },
        )?;
        remaining_bytes -= page.bytes;
        remaining_items -= page.rows.len();
        let (_, message) = page
            .rows
            .into_iter()
            .next()
            .ok_or_else(|| invalid("missing trusted metadata source"))?;
        let physical = rustx_types::context::compaction_metadata::retired_span_metadata(
            std::slice::from_ref(&message),
        );
        read_files.extend_from_slice(physical.read_files());
        modified_files.extend_from_slice(physical.modified_files());
    }
    let expected = rustx_types::message::types::CompactionSummaryMetadata::accumulate(
        inherited.iter(),
        read_files,
        modified_files,
    );
    if metadata != &expected {
        return Err(invalid("untrusted cumulative file-operation metadata"));
    }
    Ok(())
}

/// Read both original publication coordinates inside the commit transaction.
fn activation_coordinates(
    transaction: &Transaction<'_>,
) -> Result<(u64, u64), ConversationStoreError> {
    let sequence: i64 = transaction
        .query_row(
            "SELECT (record->>'$.event_seq') FROM conversations WHERE rowid=rustx_conversation_row()",
            [],
            |row| row.get(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let ledger = transaction
        .query_row_cached(
            "SELECT coalesce(max(message_ordinal),0) FROM conversation_entries WHERE message_ordinal IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    Ok((nonnegative(sequence, "completion sequence")? + 1, ledger))
}

#[allow(clippy::too_many_lines)] // Validate and commit one atomic projection transaction.
pub fn commit(
    guard: &super::event_insert::Guard,
    transaction: &Transaction<'_>,
    scope: &ConversationId,
    mut input: ProjectionCommitInput,
    mut stage: impl FnMut(super::CompactionFaultOperation) -> Result<(), ConversationStoreError>,
) -> Result<ProjectionCommitReceipt, ConversationStoreError> {
    if input.grant.operation_id() != &input.operation_id {
        return Err(invalid("foreign compaction commit grant"));
    }
    input.candidate.validate_budget()?;
    let fingerprint = input.candidate.fingerprint();
    if let Some(receipt) = receipt(transaction, &input.operation_id, &fingerprint)? {
        return Ok(receipt);
    }
    let actual = head(transaction)?;
    if actual.as_ref().map(|p| &p.candidate.checkpoint_id) != input.candidate.expected_head.as_ref()
    {
        return Err(ConversationStoreError::ProjectionHeadChanged);
    }
    if owner(transaction, input.owner.attempt_id.as_ref())? != input.owner {
        return Err(invalid("lost execution fencing"));
    }
    let reactivated = first_activation(transaction, &input.candidate.checkpoint_id)?
        .map(|id| activated(transaction, id))
        .transpose()?;
    if let Some(existing) = &reactivated {
        let expected = std::mem::replace(
            &mut input.candidate.expected_head,
            existing.candidate.expected_head.clone(),
        );
        let same_content = input.candidate == existing.candidate;
        input.candidate.expected_head = expected;
        if !same_content || input.occupancy != existing.occupancy || input.prefix_proof.is_some() {
            return Err(invalid("reactivation changes immutable checkpoint content"));
        }
        let cut = super::compaction_resources::cut(transaction, scope)?;
        compile_history(transaction, scope, &cut, Some(existing))?;
    } else {
        crate::sqlite::auxiliary_lineage::validate_local_reference(
            transaction,
            scope,
            &input.candidate,
            &input.operation_id,
        )?;
        coverage::validate_commit(transaction, scope, &input, actual.as_ref())?;
        validate_dependencies(transaction, scope, &input.candidate)?;
    }
    stage(super::CompactionFaultOperation::BeforeContentInsert)?;
    if reactivated.is_none() {
        store_checkpoint(
            transaction,
            scope,
            &input.candidate,
            &fingerprint,
            input.occupancy.as_ref(),
        )?;
    }
    stage(super::CompactionFaultOperation::AfterContentInsert)?;
    let (candidate, candidate_fingerprint) = reactivated.map_or_else(
        || (input.candidate, fingerprint.clone()),
        |checkpoint| (checkpoint.candidate, checkpoint.fingerprint),
    );
    let activation_id = ProjectionActivationId(
        latest_activation(transaction)?
            .checked_add(1)
            .ok_or(ConversationStoreError::SequenceExhausted)?,
    );
    let event = RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(""),
        sequence: 0,
        conversation_id: scope.clone(),
        attempt_id: input.owner.attempt_id.clone(),
        turn_id: input.turn_id,
        timestamp: input.timestamp,
        event: RuntimeEvent::CompactionCompleted {
            operation_id: input.operation_id.clone(),
            checkpoint_id: candidate.checkpoint_id.clone(),
            activation_id,
            generation: activation_id.0,
            tokens_before: input.tokens_before,
            estimated_tokens_after: input.estimated_tokens_after,
            occupancy: input.occupancy.clone(),
        },
    };
    let (completed_journal, activated_ledger) = activation_coordinates(transaction)?;
    let activation = ProjectionActivation {
        activation: activation_id,
        ledger: LedgerFrontier(activated_ledger),
        checkpoint_id: candidate.checkpoint_id.clone(),
        origin: OriginActivation {
            conversation_id: scope.clone(),
            activation: activation_id,
            completed_journal: JournalFrontier(completed_journal),
        },
        destination_installation: None,
    };
    let covered = covered_position(transaction, candidate.base_frontier)?;
    stage(super::CompactionFaultOperation::BeforeCompletionInsert)?;
    let completed = super::journal::persist_checkpoint_event(
        guard,
        transaction,
        scope,
        event,
        &super::journal::CheckpointCommit {
            activation: &activation,
            candidate: &candidate,
            fingerprint: &candidate_fingerprint,
            operation_fingerprint: &fingerprint,
            covered,
        },
    )?
    .event;
    stage(super::CompactionFaultOperation::AfterActivationInsert)?;
    stage(super::CompactionFaultOperation::AfterHeadTransition)?;
    if completed.sequence != activation.origin.completed_journal.0 {
        return Err(invalid("completion Journal coordinate mismatch"));
    }
    stage(super::CompactionFaultOperation::AfterCompletionInsert)?;
    let result = ProjectionCommitReceipt {
        newly_committed: true,
        operation_id: input.operation_id,
        candidate_fingerprint: fingerprint,
        checkpoint: ProjectionCheckpoint {
            candidate,
            fingerprint: candidate_fingerprint,
            activation,
            occupancy: input.occupancy,
        },
        completed,
    };
    super::projection_publication::index(
        transaction,
        result.completed.sequence,
        &result.candidate_fingerprint,
        result
            .completed
            .observation
            .as_ref()
            .and_then(|ephemeral| ephemeral.get::<NativeObservationBatch>()),
    )?;
    stage(super::CompactionFaultOperation::AfterReceiptInsert)?;
    Ok(result)
}

/// Warm native selection is the same persistent root extended by committed C delta.
/// External/same-connection mutation invalidates this owner before reuse.
pub fn selected_history(
    connection: &Connection,
    scope: &ConversationId,
    owner: &super::history_cache::Owner,
) -> Result<crate::projection::HistoricalModelInput, ConversationStoreError> {
    let cut = super::compaction_resources::cut(connection, scope)?;
    selected_history_cut(connection, scope, owner, &cut)
}

/// Auxiliary reads may run while a primary Tool batch is still executing.
/// Select the prefix before the earliest unresolved Tail call, using the native
/// occurrence index in the same snapshot. Primary compilation remains strict.
pub fn auxiliary_history(
    connection: &Connection,
    scope: &ConversationId,
    owner: &super::history_cache::Owner,
) -> Result<
    (
        crate::projection::HistoricalModelInput,
        rustx_types::context::resources::ResourceReadCut,
    ),
    ConversationStoreError,
> {
    let mut cut = super::compaction_resources::cut(connection, scope)?;
    let base = head(connection)?.map_or(LedgerFrontier(0), |p| p.candidate.base_frontier);
    let pending = super::canonical::tools::pending(connection, base.0, cut.ledger.0, 1)?
        .first()
        .map(|(position, _, _)| *position);
    if let Some(pending) = pending {
        cut.ledger = LedgerFrontier(
            pending
                .checked_sub(1)
                .ok_or_else(|| invalid("invalid pending Tool ledger"))?,
        );
    }
    let history = selected_history_cut(connection, scope, owner, &cut)?;
    Ok((history, cut))
}

fn selected_history_cut(
    connection: &Connection,
    scope: &ConversationId,
    owner: &super::history_cache::Owner,
    cut: &rustx_types::context::resources::ResourceReadCut,
) -> Result<crate::projection::HistoricalModelInput, ConversationStoreError> {
    let epoch = owner.capture(connection)?;
    let published = journal_frontier(connection, i64::MAX as u64)?;
    let mut slot = owner
        .history
        .lock()
        .map_err(|_| storage("native selected history owner"))?;
    let cached = slot
        .as_ref()
        .filter(|(prior, h)| {
            epoch != u64::MAX
                && *prior == epoch
                && h.cut.activation.0 == published
                && h.cut.ledger <= cut.ledger
        })
        .map(|(_, h)| h.clone());
    let mut result = if let Some(mut history) = cached {
        append_history_delta(connection, scope, cut, &mut history, &owner.bodies)?;
        history
    } else {
        compile_history_with_bodies(
            connection,
            scope,
            cut,
            head(connection)?.as_ref(),
            Some(&owner.bodies),
        )?
    };
    result
        .input_manifest
        .certify_selection(owner.id, epoch, result.cut.clone());
    result.messages = result
        .input_manifest
        .messages_with_preparation(&result.messages);
    owner
        .frontier
        .store(cut.ledger.0, std::sync::atomic::Ordering::Release);
    owner
        .journal_frontier
        .store(cut.journal.0, std::sync::atomic::Ordering::Release);
    *slot = Some((epoch, result.clone()));
    Ok(result)
}

type PendingTailCalls = std::collections::BTreeMap<
    rustx_types::message::types::ToolCallOccurrenceRef,
    (
        u32,
        u32,
        rustx_types::model::projected::CanonicalMessageRef,
        rustx_types::runtime::identity::ToolCallId,
        rustx_types::runtime::identity::ToolId,
        Arc<Vec<[u8; 32]>>,
    ),
>;
fn append_history_message(
    scope: &ConversationId,
    history: &mut crate::projection::HistoricalModelInput,
    pending: &mut PendingTailCalls,
    bodies: &rustx_conversation::bodies::CanonicalBodies,
    message: rustx_types::message::types::MessageBlock,
) -> Result<(), ConversationStoreError> {
    use rustx_types::model::projected::FrozenModelInput;
    let index = u32::try_from(history.input_manifest.len())
        .map_err(|_| invalid("request occurrence overflow"))?;
    history.input_manifest = history
        .input_manifest
        .append_shared(scope, bodies.share(message));
    let FrozenModelInput::Original(reference) = history.input_manifest.get(index as usize).unwrap()
    else {
        unreachable!()
    };
    let reference = reference.clone();
    let selected_messages = history
        .input_manifest
        .messages_with_preparation(&history.messages);
    let value = &selected_messages[index as usize];
    let rustx_types::model::input::ModelInputMessage::Canonical(message) = value else {
        unreachable!()
    };
    match message {
        rustx_types::message::types::MessageBlock::Assistant(assistant) => {
            let origins = crate::model::occurrence::native_origins(&value.view());
            for (block, content) in assistant.content.iter().enumerate() {
                if let rustx_types::message::types::AssistantContentBlock::ToolCall(call) = content
                {
                    let block = u32::try_from(block)
                        .map_err(|_| invalid("canonical call block overflow"))?;
                    let occurrence = rustx_types::message::types::ToolCallOccurrenceRef::new(
                        assistant.id.clone(),
                        rustx_types::message::types::ContentBlockIndex::new(block),
                    );
                    pending.insert(
                        occurrence,
                        (
                            index,
                            block,
                            reference.clone(),
                            call.id.clone(),
                            call.tool_id.clone(),
                            Arc::clone(&origins),
                        ),
                    );
                }
            }
        }
        rustx_types::message::types::MessageBlock::Tool(result) => {
            let (call_message, call_block, assistant, wire_id, tool_id, native_origins) = pending
                .remove(&result.occurrence)
                .ok_or_else(|| invalid("orphan canonical Tail ToolResult"))?;
            if result.tool_call_id != wire_id || result.tool_id != tool_id {
                return Err(invalid(
                    "Tail ToolResult disagrees with physical call occurrence",
                ));
            }
            history.tool_associations.push_back(
                crate::model::occurrence::HistoricalToolAssociation {
                    call_message,
                    call_block,
                    result_message: index,
                    source: crate::model::occurrence::CanonicalCallSource {
                        assistant,
                        block: result.occurrence.block_index,
                    },
                    wire_id: Some(crate::model::occurrence::ProviderWireCorrelationId(
                        wire_id.to_string(),
                    )),
                    native_origins,
                },
            );
        }
        rustx_types::message::types::MessageBlock::User(_) => {}
    }
    Ok(())
}

fn append_history_delta(
    connection: &Connection,
    scope: &ConversationId,
    cut: &rustx_types::context::resources::ResourceReadCut,
    history: &mut crate::projection::HistoricalModelInput,
    bodies: &rustx_conversation::bodies::CanonicalBodies,
) -> Result<(), ConversationStoreError> {
    let mut after = history.cut.ledger;
    let mut pending = std::collections::BTreeMap::new();
    loop {
        let page = super::compaction_resources::messages(
            connection,
            scope,
            cut,
            after,
            None,
            ResourceLimits::default(),
        )?;
        if page.rows.is_empty() {
            break;
        }
        history.materialized_bytes = history
            .materialized_bytes
            .checked_add(page.bytes)
            .ok_or_else(|| invalid("historical Tail byte overflow"))?;
        if history.materialized_bytes > ResourceLimits::default().total_bytes
            || history.messages.len() + page.rows.len() > ResourceLimits::default().total_items
        {
            return Err(invalid("historical Tail materialization exceeds bound"));
        }
        for (position, message) in page.rows {
            if !message.is_aborted_assistant() {
                append_history_message(scope, history, &mut pending, bodies, message)?;
            }
            after = LedgerFrontier(position);
        }
    }
    if !pending.is_empty() {
        return Err(invalid(
            "canonical Tail ends inside an incomplete Tool batch",
        ));
    }
    history.cut.ledger = cut.ledger;
    history.messages = history
        .input_manifest
        .messages_with_preparation(&history.messages);
    Ok(())
}

pub fn history_at(
    connection: &Connection,
    scope: &ConversationId,
    expected: Option<&crate::projection::RequestHistoryCut>,
) -> Result<crate::projection::HistoricalModelInput, ConversationStoreError> {
    let mut read_cut = super::compaction_resources::cut(connection, scope)?;
    let checkpoint = head(connection)?;
    if let Some(expected) = expected {
        if expected.ledger > read_cut.ledger
            || checkpoint.as_ref().map(|p| &p.candidate.checkpoint_id)
                != expected.checkpoint_id.as_ref()
            || checkpoint
                .as_ref()
                .map_or(ProjectionActivationId(0), |p| p.activation.activation)
                != expected.activation
            || checkpoint
                .as_ref()
                .map_or(LedgerFrontier(0), |p| p.candidate.base_frontier)
                != expected.base_frontier
        {
            return Err(invalid(
                "request history cut disagrees with projection authority",
            ));
        }
        read_cut.ledger = expected.ledger;
    }
    compile_history(connection, scope, &read_cut, checkpoint.as_ref())
}

#[allow(clippy::too_many_lines)] // One bounded checkpoint/Tail compilation under the native read transaction.
fn compile_history(
    connection: &Connection,
    scope: &ConversationId,
    read_cut: &rustx_types::context::resources::ResourceReadCut,
    checkpoint: Option<&ProjectionCheckpoint>,
) -> Result<crate::projection::HistoricalModelInput, ConversationStoreError> {
    compile_history_with_bodies(connection, scope, read_cut, checkpoint, None)
}

#[allow(clippy::too_many_lines)]
fn compile_history_with_bodies(
    connection: &Connection,
    scope: &ConversationId,
    read_cut: &rustx_types::context::resources::ResourceReadCut,
    checkpoint: Option<&ProjectionCheckpoint>,
    bodies: Option<&rustx_conversation::bodies::CanonicalBodies>,
) -> Result<crate::projection::HistoricalModelInput, ConversationStoreError> {
    use crate::projection::{HistoricalModelInput, RequestHistoryCut};
    let mut messages = Vec::new();
    let mut tool_associations = Vec::new();
    let mut pending_tail = std::collections::BTreeMap::new();
    let base = checkpoint
        .as_ref()
        .map_or(LedgerFrontier(0), |p| p.candidate.base_frontier);
    if let Some(checkpoint) = &checkpoint {
        validate_current_dependencies(connection, scope, &checkpoint.candidate)?;
        let compiled = compile_checkpoint(&checkpoint.candidate, |source, body_required| {
            super::compaction_resources::dependency(
                connection,
                scope,
                &checkpoint.candidate.read_cut,
                source,
                body_required,
                ResourceLimits::default(),
            )
        })?;
        let mut origins = std::collections::HashMap::new();
        for tool in &compiled.tools {
            let item = &checkpoint.candidate.items[tool.call.message.item_index as usize];
            let assistant = match &item.message {
                CheckpointMessage::Original(source) => source.clone(),
                CheckpointMessage::Derived(_) => item
                    .call_sources
                    .iter()
                    .find(|source| source.block == tool.call.block)
                    .ok_or_else(|| invalid("missing compiled Derived call source"))?
                    .assistant
                    .clone(),
            };
            tool_associations.push(crate::model::occurrence::HistoricalToolAssociation {
                call_message: tool.call.message.item_index,
                call_block: tool.call.block.0,
                result_message: tool.result.item_index,
                source: crate::model::occurrence::CanonicalCallSource {
                    assistant,
                    block: tool.canonical_source.block_index,
                },
                wire_id: Some(crate::model::occurrence::ProviderWireCorrelationId(
                    tool.wire_id.to_string(),
                )),
                native_origins: Arc::clone(
                    origins
                        .entry(tool.call.message.item_index)
                        .or_insert_with(|| {
                            crate::model::occurrence::native_origins(
                                &compiled.messages[tool.call.message.item_index as usize].view(),
                            )
                        }),
                ),
            });
        }
        messages = compiled.messages;
    }
    let mut after = base;
    let mut bytes = crate::context_resources::bounded_encoded_len(
        &messages,
        ResourceLimits::default().total_bytes,
    )?;
    loop {
        let page = super::compaction_resources::messages(
            connection,
            scope,
            read_cut,
            after,
            None,
            ResourceLimits::default(),
        )?;
        if page.rows.is_empty() {
            break;
        }
        bytes = bytes
            .checked_add(page.bytes)
            .ok_or_else(|| invalid("historical Tail byte overflow"))?;
        if bytes > ResourceLimits::default().total_bytes
            || messages.len() + page.rows.len() > ResourceLimits::default().total_items
        {
            return Err(invalid("historical Tail materialization exceeds bound"));
        }
        for (position, message) in page.rows {
            if message.is_aborted_assistant() {
                after = LedgerFrontier(position);
                continue;
            }
            let index = u32::try_from(messages.len())
                .map_err(|_| invalid("request occurrence overflow"))?;
            match &message {
                rustx_types::message::types::MessageBlock::Assistant(assistant) => {
                    let origins = crate::model::occurrence::native_origins(
                        &rustx_types::model::projected::ModelMessageView::from(&message),
                    );
                    for (block, content) in assistant.content.iter().enumerate() {
                        if let rustx_types::message::types::AssistantContentBlock::ToolCall(call) =
                            content
                        {
                            let block = u32::try_from(block)
                                .map_err(|_| invalid("canonical call block overflow"))?;
                            let occurrence =
                                rustx_types::message::types::ToolCallOccurrenceRef::new(
                                    assistant.id.clone(),
                                    rustx_types::message::types::ContentBlockIndex::new(block),
                                );
                            pending_tail.insert(
                                occurrence,
                                (
                                    index,
                                    block,
                                    rustx_types::model::projected::CanonicalMessageRef::of(
                                        scope, &message,
                                    ),
                                    call.id.clone(),
                                    call.tool_id.clone(),
                                    Arc::clone(&origins),
                                ),
                            );
                        }
                    }
                }
                rustx_types::message::types::MessageBlock::Tool(result) => {
                    let (call_message, call_block, assistant, wire_id, tool_id, native_origins) =
                        pending_tail
                            .remove(&result.occurrence)
                            .ok_or_else(|| invalid("orphan canonical Tail ToolResult"))?;
                    if result.tool_call_id != wire_id || result.tool_id != tool_id {
                        return Err(invalid(
                            "Tail ToolResult disagrees with physical call occurrence",
                        ));
                    }
                    tool_associations.push(crate::model::occurrence::HistoricalToolAssociation {
                        call_message,
                        call_block,
                        result_message: index,
                        source: crate::model::occurrence::CanonicalCallSource {
                            assistant,
                            block: result.occurrence.block_index,
                        },
                        wire_id: Some(crate::model::occurrence::ProviderWireCorrelationId(
                            wire_id.to_string(),
                        )),
                        native_origins,
                    });
                }
                rustx_types::message::types::MessageBlock::User(_) => {}
            }
            after = LedgerFrontier(position);
            messages.push(message.into());
        }
    }
    if !pending_tail.is_empty() {
        return Err(invalid(
            "canonical Tail ends inside an incomplete Tool batch",
        ));
    }
    let mut input_manifest =
        rustx_types::model::selected_input::SelectedInputManifest::from_messages(
            scope,
            std::iter::empty(),
        );
    for message in messages {
        let actual = match (message, bodies) {
            (rustx_types::model::input::ModelInputMessage::Canonical(message), Some(bodies)) => {
                bodies.share(message)
            }
            (message, _) => Arc::new(message),
        };
        input_manifest = input_manifest.append_shared(scope, actual);
    }
    Ok(HistoricalModelInput {
        tool_associations: tool_associations.into_iter().collect(),
        cut: RequestHistoryCut {
            ledger: read_cut.ledger,
            checkpoint_id: checkpoint
                .as_ref()
                .map(|p| p.candidate.checkpoint_id.clone()),
            activation: checkpoint
                .as_ref()
                .map_or(ProjectionActivationId(0), |p| p.activation.activation),
            base_frontier: base,
        },
        messages: input_manifest.messages(),
        input_manifest,
        checkpoint_fingerprint: checkpoint.map(|p| Arc::from(p.fingerprint.as_str())),
        materialized_bytes: bytes,
    })
}

pub fn install_lineage(
    transaction: &Transaction<'_>,
    scope: &ConversationId,
    checkpoints: &[ProjectionCheckpoint],
) -> Result<(), ConversationStoreError> {
    let history: Option<String> = transaction
        .query_row(
            "SELECT CASE WHEN octet_length((record->>'$.seed.history_digest'))=64 THEN (record->>'$.seed.history_digest') END FROM conversations WHERE rowid=rustx_conversation_row() AND json_type(record,'$.seed') IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .map_err(|e| storage(e.to_string()))?;
    let history = history.ok_or_else(|| invalid("invalid installed history digest"))?;
    transaction
        .execute(
            "UPDATE conversations SET record=json_set(record,'$.seed.projection_count',0,'$.seed.projection_digest',?1) WHERE rowid=rustx_conversation_row()",
            [inherited_count_digest(&history, 0)],
        )
        .map_err(|e| storage(e.to_string()))?;
    let mut last = None;
    let mut previous_checkpoint = None;
    let mut previous_ledger = LedgerFrontier(0);
    for checkpoint in checkpoints {
        let candidate = &checkpoint.candidate;
        if candidate.read_cut.conversation_id != *scope
            || checkpoint.activation.destination_installation.is_none()
            || candidate.fingerprint() != checkpoint.fingerprint
        {
            return Err(invalid("inherited projection scope or integrity mismatch"));
        }
        if candidate.prefix_coverage.is_some() {
            return Err(invalid(
                "inherited checkpoints cannot install source-native coverage authority",
            ));
        }
        let actual_cut = super::compaction_resources::cut(transaction, scope)?;
        let first = first_activation(transaction, &candidate.checkpoint_id)?;
        if checkpoint.activation.checkpoint_id != candidate.checkpoint_id
            || checkpoint.activation.activation.0
                != last.map_or(1, |a: ProjectionActivationId| a.0 + 1)
            || checkpoint.activation.ledger < previous_ledger
            || candidate.base_frontier > checkpoint.activation.ledger
            || checkpoint.activation.ledger > actual_cut.ledger
            || candidate.read_cut.ledger > actual_cut.ledger
            || candidate.read_cut.projection_activation > last.unwrap_or_default()
            || (first.is_none() && candidate.expected_head.as_ref() != previous_checkpoint.as_ref())
        {
            return Err(invalid(
                "inconsistent inherited projection activation boundary",
            ));
        }
        if let Some(first) = first {
            let stored = activated(transaction, first)?;
            if stored.candidate != *candidate || stored.occupancy != checkpoint.occupancy {
                return Err(invalid("inherited reactivation changes checkpoint content"));
            }
        } else {
            validate_dependencies(transaction, scope, candidate)?;
            store_checkpoint(
                transaction,
                scope,
                candidate,
                &checkpoint.fingerprint,
                checkpoint.occupancy.as_ref(),
            )?;
        }
        let activation = &checkpoint.activation;
        crate::records::entries::append_entry(
            transaction,
            scope,
            crate::records::entries::EntryContext::Head,
            "checkpoint_installed",
            Some(covered_position(transaction, candidate.base_frontier)?),
            0,
            &head_record(activation)?,
        )?;
        transaction
            .execute(
                "UPDATE conversations SET record=json_set(record,'$.seed.projection_count',?1,'$.seed.projection_digest',?2) WHERE rowid=rustx_conversation_row()",
                params![
                    seq_to_i64(activation.activation.0)?,
                    inherited_count_digest(&history, activation.activation.0)
                ],
            )
            .map_err(|e| storage(e.to_string()))?;
        super::observation_projection::index(transaction, checkpoint)?;
        last = Some(activation.activation);
        previous_checkpoint = Some(candidate.checkpoint_id.clone());
        previous_ledger = activation.ledger;
    }
    // Intentionally no local CompactionCompleted, request, usage or execution fact.
    Ok(())
}

pub fn verify_lineage(
    connection: &Connection,
    checkpoints: &[ProjectionCheckpoint],
) -> Result<(), ConversationStoreError> {
    for expected in checkpoints {
        if activated(connection, expected.activation.activation.0)? != *expected {
            return Err(invalid("immutable inherited projection bootstrap changed"));
        }
    }
    Ok(())
}

/// Current model input owns its Derived bodies. A parent checkpoint is an
/// immutable provenance dependency, not an instruction to replay its historical
/// selection or hydrate its retired Originals. Lineage installation validates
/// each retained historical checkpoint independently for subsequent forks.
type ProvenanceHeader = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<u64>,
    u64,
);
pub fn validate_current_dependencies(
    connection: &Connection,
    scope: &ConversationId,
    value: &CheckpointCandidate,
) -> Result<(), ConversationStoreError> {
    crate::sqlite::auxiliary_lineage::validate_installed_reference(connection, scope, value)?;
    for item in &value.items {
        if let CheckpointMessage::Derived(derived) = &item.message {
            for source in &derived.checkpoint_sources {
                if source.conversation_id != *scope {
                    return Err(invalid("foreign checkpoint provenance"));
                }
                let row:Option<ProvenanceHeader> = connection.query_row("SELECT CASE WHEN octet_length(candidate_fingerprint)=64 THEN CASE WHEN typeof(candidate_fingerprint)='text' AND length(candidate_fingerprint)=64 AND candidate_fingerprint NOT GLOB '*[^0-9a-f]*' THEN candidate_fingerprint END END,CASE WHEN octet_length(candidate_json)<=8388608 THEN rustx_content_digest(candidate_json) END,CASE WHEN octet_length(json_extract(CASE WHEN octet_length(candidate_json)<=8388608 THEN candidate_json END,'$.read_cut.conversation_id'))<=1024 THEN json_extract(CASE WHEN octet_length(candidate_json)<=8388608 THEN candidate_json END,'$.read_cut.conversation_id') END,json_extract(CASE WHEN octet_length(candidate_json)<=8388608 THEN candidate_json END,'$.base_frontier'),a.activation FROM checkpoint_documents p JOIN checkpoint_heads a ON a.position=p.position AND a.checkpoint_id=p.checkpoint_id AND p.scope=a.conversation_id WHERE p.checkpoint_id=?1 AND p.scope=rustx_conversation_row()",[source.checkpoint_id.as_str()],|r|Ok((admitted_fingerprint(r,0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional().map_err(|e|storage(e.to_string()))?;
                let Some((fingerprint, digest, parent_scope, base, activation)) = row else {
                    return Err(invalid("missing immutable checkpoint provenance"));
                };
                if fingerprint.as_deref() != Some(source.content_digest.as_str())
                    || digest != fingerprint
                    || parent_scope.as_deref() != Some(scope.as_str())
                    || base.is_none_or(|base| base > value.base_frontier.0)
                    || activation > value.read_cut.projection_activation.0
                {
                    return Err(invalid(
                        "corrupted, oversized or future checkpoint provenance",
                    ));
                }
            }
        }
    }
    Ok(())
}

pub fn at_journal_cut(
    connection: &Connection,
    through: u64,
) -> Result<Option<ProjectionCheckpoint>, ConversationStoreError> {
    let id = journal_frontier(connection, through)?;
    (id != 0).then(|| activated(connection, id)).transpose()
}

fn activation_at_journal_cut(
    connection: &Connection,
    through: u64,
) -> Result<Option<ProjectionActivation>, ConversationStoreError> {
    let id = journal_frontier(connection, through)?;
    (id != 0)
        .then(|| activation_at(connection, ProjectionActivationId(id)))
        .transpose()
}

/// Certifies an unchanged native history plus explicit newly committed Context delta.
/// Any unsupported edit or mutation evidence uses the full independent validator.
pub fn validate_warm_selection(
    connection: &Connection,
    scope: &ConversationId,
    snapshot: &crate::model::snapshot::RequestSnapshot,
    owner: &super::history_cache::Owner,
    epoch: u64,
) -> Result<bool, ConversationStoreError> {
    use rustx_types::model::projected::FrozenModelInput;
    use rustx_types::model::selected_input::{InputNodeKind, SelectionEdit};
    let Some(origin) = &snapshot.input.origin else {
        return Ok(false);
    };
    if owner.epoch.load(std::sync::atomic::Ordering::Acquire) != epoch
        || origin.owner != owner.id
        || origin.epoch != epoch
        || origin.cut != snapshot.history_cut
        || epoch == u64::MAX
        || !snapshot.selected_fingerprint_matches()
    {
        return Ok(false);
    }
    let slot = owner
        .history
        .lock()
        .map_err(|_| storage("native selected history owner"))?;
    let Some((cached_epoch, history)) = slot.as_ref() else {
        return Ok(false);
    };
    let same_root = match (&origin.baseline, &history.input_manifest.root) {
        (None, None) => true,
        (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
        _ => false,
    };
    if *cached_epoch != epoch
        || history.cut != origin.cut
        || !same_root
        || snapshot.unresolved_output_carryover.is_some()
    {
        return Ok(false);
    }
    if (!history.tool_associations.is_empty() || !snapshot.tool_associations.is_empty())
        && !snapshot.tool_associations.certifies(origin, snapshot)
    {
        return Ok(false);
    }
    let mut expected = history.input_manifest.len();
    let mut seen = std::collections::BTreeSet::new();
    for edit in &snapshot.input.edits {
        let SelectionEdit::Append { index, node } = edit;
        if *index != expected {
            return Err(invalid("native selected append order"));
        }
        let InputNodeKind::Leaf(value) = &node.kind else {
            return Ok(false);
        };
        let Some(FrozenModelInput::Original(reference)) = value.as_deref() else {
            return Ok(false);
        };
        if !snapshot.request_context_ids.contains(&reference.message_id)
            && !snapshot
                .contributions
                .iter()
                .any(|c| c.message_id == reference.message_id)
        {
            return Err(invalid("native selected append is not admitted Context"));
        }
        if !seen.insert(reference.message_id.clone()) {
            return Err(invalid("duplicate native selected Context"));
        }
        let message = super::canonical::ledger::load_message(connection, &reference.message_id)?;
        if reference.conversation_id != *scope
            || !reference.matches(&message)
            || !matches!(message,rustx_types::message::types::MessageBlock::User(user) if matches!(user.kind,rustx_types::message::types::InboundKind::Context(_)))
        {
            return Err(invalid("native selected Context integrity"));
        }
        expected += 1;
    }
    if expected != snapshot.input.len() {
        return Err(invalid("native selected append count"));
    }
    for id in snapshot
        .request_context_ids
        .iter()
        .chain(snapshot.contributions.iter().map(|c| &c.message_id))
    {
        if !seen.contains(id) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Validate selection without repeating any dynamic semantic transformation.
/// The frozen bodies remain Agent-owned; this checks their immutable history origins and order.
#[allow(clippy::too_many_lines)] // One expected-input reconstruction and its item-by-item comparison.
pub fn validate_request_selection(
    connection: &Connection,
    scope: &ConversationId,
    snapshot: &crate::model::snapshot::RequestSnapshot,
) -> Result<(), ConversationStoreError> {
    use rustx_types::model::{input::ModelInputMessage, projected::FrozenModelInput};
    let history = history_at(connection, scope, Some(&snapshot.history_cut))?;
    let historical_len = history.messages.len();
    let mut expected = history.messages.to_vec();
    let mut core_ids = Vec::new();
    for id in snapshot
        .contributions
        .iter()
        .map(|r| &r.message_id)
        .chain(snapshot.request_context_ids.iter())
    {
        if !core_ids.contains(id) {
            core_ids.push(id.clone());
        }
    }
    for id in core_ids {
        if expected.iter().any(|m| m.canonical_id() == Some(&id)) {
            continue;
        }
        let message = super::canonical::ledger::load_message(connection, &id)?;
        if !matches!(&message,rustx_types::message::types::MessageBlock::User(user) if matches!(user.kind,rustx_types::message::types::InboundKind::Context(_)))
        {
            return Err(invalid(
                "core request Context is not a canonical Context fact",
            ));
        }
        expected.push(ModelInputMessage::Canonical(message));
    }
    if let Some(carryover) = &snapshot.unresolved_output_carryover {
        let at = match &snapshot.unresolved_output_carryover_anchor {
            Some(rustx_types::model::input::RequestOnlyInsertionAnchor::BeforeMessage(id)) => {
                expected
                    .iter()
                    .position(|m| m.canonical_id() == Some(id))
                    .ok_or_else(|| invalid("missing core carryover anchor"))?
            }
            Some(rustx_types::model::input::RequestOnlyInsertionAnchor::AfterCanonical) => {
                historical_len
            }
            None => return Err(invalid("unanchored core carryover")),
        };
        expected.insert(
            at,
            ModelInputMessage::RequestOnly(
                rustx_types::model::input::RequestOnlyModelContext::UnresolvedOutputCarryover(
                    carryover.clone(),
                ),
            ),
        );
    }
    // Runtime feedback is runtime-authored request-only text that names no
    // history, and it is only ever the last item of a request.
    if let Some(FrozenModelInput::RequestOnly(
        feedback @ rustx_types::model::input::RequestOnlyModelContext::RuntimeFeedback { .. },
    )) = snapshot.input.get(expected.len())
    {
        expected.push(ModelInputMessage::RequestOnly(feedback.clone()));
    }
    if snapshot.input.len() != expected.len() {
        return Err(invalid(
            "frozen request selection omits or adds historical/core items",
        ));
    }
    for (actual, expected) in snapshot.input.iter().zip(expected) {
        let valid = match (actual, expected) {
            (FrozenModelInput::Original(reference), ModelInputMessage::Canonical(message)) => {
                reference
                    == &rustx_types::model::projected::CanonicalMessageRef::of(scope, &message)
            }
            (FrozenModelInput::Derived(derived), ModelInputMessage::Canonical(message)) => {
                derived.sources
                    == [rustx_types::model::projected::CanonicalMessageRef::of(
                        scope, &message,
                    )]
                    && derived.checkpoint_sources.is_empty()
                    && rustx_types::model::transformations::valid(
                        &rustx_types::model::projected::ProjectedMessage::from(&message),
                        &derived.message,
                        &[],
                        &derived.transformations,
                    )
            }
            (FrozenModelInput::Derived(derived), ModelInputMessage::Derived(expected)) => {
                derived.sources == expected.sources
                    && derived.checkpoint_sources == expected.checkpoint_sources
                    && rustx_types::model::transformations::valid(
                        &expected.message,
                        &derived.message,
                        &expected.transformations,
                        &derived.transformations,
                    )
            }

            (FrozenModelInput::RequestOnly(actual), ModelInputMessage::RequestOnly(expected)) => {
                actual == &expected
            }
            _ => false,
        };
        if !valid {
            return Err(invalid(
                "frozen request revives excluded history or changes historical ordering",
            ));
        }
    }
    Ok(())
}

/// Original completion or inherited installation selects the actual native head.
pub fn observation_head_id(
    connection: &Connection,
    through: u64,
) -> Result<Option<u64>, ConversationStoreError> {
    journal_frontier(connection, through).map(|id| (id > 0).then_some(id))
}

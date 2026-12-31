//! The checkpoint transaction is the sole historical projection mutation boundary.

mod coverage;
mod pages;
mod store;
use super::{
    Connection, ConversationStoreError, OptionalExtension, Transaction, decode, encode,
    nonnegative, params, seq_to_i64, sqlite_error, storage,
};
use crate::context_resources::{JournalFrontier, LedgerFrontier, ResourceLimits, ResourceReadCut};
use crate::observation::NativeObservationBatch;
use crate::projection::{
    HistoricalModelInput, ProjectionCheckpoint, ProjectionCommitInput, ProjectionCommitReceipt,
    ProjectionOwner,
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

/// Small immutable publication coordinates, committed with the activation.
/// Integrity covers these coordinates independently of activation payload bytes.
pub struct EligibilityHeader {
    id: u64,
    pub(super) checkpoint: String,
    pub(super) ledger: u64,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    installed_fingerprint: Option<&'a str>,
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
        installed_fingerprint: None,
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
        })
    })
    .transpose()
}

struct Publication {
    header: EligibilityHeader,
    local_origin: Option<ConversationId>,
}

impl Publication {
    fn verify(
        header: EligibilityHeader,
        event: Option<CompletionEvidence>,
    ) -> Result<Self, ConversationStoreError> {
        let local_origin = if let Some(event) = event {
            if header.id != event.activation_id.0
                || header.journal != event.sequence
                || header.installation.is_some()
                || header.checkpoint != event.checkpoint_id.as_str()
            {
                return Err(invalid(
                    "projection selector disagrees with committed completion",
                ));
            }
            Some(event.conversation_id)
        } else {
            if header.installation.is_none() || header.journal != 0 {
                return Err(invalid(
                    "projection selector disagrees with inherited installation",
                ));
            }
            None
        };
        Ok(Self {
            header,
            local_origin,
        })
    }
}

fn publication_at(
    connection: &Connection,
    through: u64,
) -> Result<Option<Publication>, ConversationStoreError> {
    let completion = completion_at(connection, through)?;
    let inherited = inherited_count(connection)?;
    let id = if let Some(event) = &completion {
        if event.activation_id.0 <= inherited || event.sequence > through {
            return Err(invalid("inconsistent local projection publication"));
        }
        event.activation_id.0
    } else {
        inherited
    };
    if id == 0 {
        return Ok(None);
    }
    Publication::verify(eligibility_header(connection, id)?, completion).map(Some)
}

fn journal_frontier(
    connection: &Connection,
    through: u64,
) -> Result<Option<Publication>, ConversationStoreError> {
    let current = publication_at(connection, through)?;
    let id = current.as_ref().map_or(0, |p| p.header.id);
    if latest_activation(connection)? > id {
        let next = eligibility_header(connection, id + 1)?;
        if next.journal <= through || next.installation.is_some() {
            return Err(invalid(
                "missing eligible projection completion or installation",
            ));
        }
    }
    Ok(current)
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
    let Some(current) = journal_frontier(connection, journal.0)? else {
        return Ok(0);
    };
    if activation.0 == 0 {
        return Ok(0);
    }
    let head = if activation.0 < current.header.id {
        eligibility_header(connection, activation.0)?
    } else {
        current.header
    };
    let through = head.id;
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
    if id + 1 < through && eligibility_header(connection, id + 1)?.ledger <= ledger.0 {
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

pub fn activation_at(
    connection: &Connection,
    id: ProjectionActivationId,
) -> Result<ProjectionActivation, ConversationStoreError> {
    let header = eligibility_header(connection, id.0)?;
    let event = if header.installation.is_none() {
        Some(
            completion_at(connection, header.journal)?
                .ok_or_else(|| invalid("missing projection completion fact"))?,
        )
    } else {
        if id.0 > inherited_count(connection)? {
            return Err(invalid("activation is outside immutable inherited prefix"));
        }
        None
    };
    activation_content(connection, &Publication::verify(header, event)?)
}

fn activation_content(
    connection: &Connection,
    publication: &Publication,
) -> Result<ProjectionActivation, ConversationStoreError> {
    let header = &publication.header;
    let id = ProjectionActivationId(header.id);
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
            && (activation.origin.completed_journal.0 != header.journal
                || activation.origin.activation != id))
        || publication
            .local_origin
            .as_ref()
            .is_some_and(|scope| *scope != activation.origin.conversation_id)
    {
        return Err(invalid("corrupted projection activation coordinates"));
    }
    Ok(activation)
}

pub(super) fn activated(
    connection: &Connection,
    activation: u64,
) -> Result<ProjectionCheckpoint, ConversationStoreError> {
    load_checkpoint(
        connection,
        activation_at(connection, ProjectionActivationId(activation))?,
    )
}

fn load_checkpoint(
    connection: &Connection,
    activation: ProjectionActivation,
) -> Result<ProjectionCheckpoint, ConversationStoreError> {
    let stored = pages::open(connection, &activation.checkpoint_id)?;
    let candidate = stored.candidate(connection)?;
    validate_position(
        connection,
        &activation,
        &candidate.read_cut,
        candidate.base_frontier,
    )?;
    Ok(ProjectionCheckpoint {
        candidate,
        fingerprint: stored.fingerprint,
        activation,
        occupancy: stored.occupancy,
    })
}

fn validate_position(
    connection: &Connection,
    activation: &ProjectionActivation,
    cut: &ResourceReadCut,
    base: LedgerFrontier,
) -> Result<(), ConversationStoreError> {
    let (position, covered, document): (u64, u64, u64) = connection
        .query_row_cached(
            "SELECT a.position,a.head,d.position FROM checkpoint_heads a JOIN checkpoint_documents d ON d.scope=a.conversation_id AND d.checkpoint_id=a.checkpoint_id WHERE a.activation=?1",
            [activation.activation.0],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    if cut.ledger > activation.ledger
        || cut.projection_activation >= activation.activation
        || (document == position
            && cut.projection_activation.0.checked_add(1) != Some(activation.activation.0))
        || (activation.destination_installation.is_none()
            && cut.journal >= activation.origin.completed_journal)
        || document > position
        || covered >= position
        || covered != covered_position(connection, base)?
    {
        return Err(invalid(
            "checkpoint head disagrees with its covered position",
        ));
    }
    Ok(())
}

fn validate_completion(
    activation: &ProjectionActivation,
    completed: &RuntimeEventEnvelope,
) -> Result<(), ConversationStoreError> {
    if activation.destination_installation.is_some()
        || activation.origin.completed_journal.0 != completed.sequence
        || activation.origin.conversation_id != completed.conversation_id
        || !matches!(&completed.event, RuntimeEvent::CompactionCompleted { checkpoint_id, activation_id, generation, .. }
            if checkpoint_id == &activation.checkpoint_id && activation_id == &activation.activation && *generation == activation_id.0)
    {
        return Err(invalid(
            "completion does not identify this checkpoint activation",
        ));
    }
    Ok(())
}

fn trace(
    connection: &Connection,
    completed: &RuntimeEventEnvelope,
) -> Result<(Vec<crate::observation::trace::TraceRequestMessage>, bool), ConversationStoreError> {
    use crate::observation::trace::{bounds::TRACE_DETAIL_BLOCKS, request::request_message};
    use rustx_types::model::input::ModelInputMessage;
    let RuntimeEvent::CompactionCompleted {
        activation_id,
        operation_id,
        ..
    } = &completed.event
    else {
        return Err(invalid("Trace requires a compaction completion"));
    };
    let activation = activation_at(connection, *activation_id)?;
    validate_completion(&activation, completed)?;
    let matches: bool = connection.query_row_cached(
        "SELECT event_operation_id=?1 FROM entries WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?2 AND context=3",
        params![operation_id.as_str(), completed.sequence], |row| row.get(0),
    ).map_err(|error| sqlite_error(&error, error.to_string()))?;
    if !matches {
        return Err(invalid("Trace completion belongs to another operation"));
    }
    let prefix = pages::open(connection, &activation.checkpoint_id)?
        .inspect::<TRACE_DETAIL_BLOCKS>(connection)?;
    validate_position(
        connection,
        &activation,
        &prefix.read_cut,
        prefix.base_frontier,
    )?;
    let scope = &prefix.read_cut.conversation_id;
    let mut resolve =
        super::compaction_resources::dependencies(connection, scope, &prefix.read_cut);
    let mut messages = Vec::new();
    for item in prefix.items.items {
        let input = match item.message {
            CheckpointMessage::Original(source) => {
                let dependency = resolve(&source, true)?;
                if dependency.reference != source || dependency.frontier > prefix.base_frontier {
                    return Err(invalid("Trace Original differs from its checkpoint source"));
                }
                ModelInputMessage::Canonical(
                    dependency
                        .body
                        .ok_or_else(|| invalid("missing Trace Original"))?,
                )
            }
            CheckpointMessage::Derived(derived) => ModelInputMessage::Derived(*derived),
        };
        messages.push(request_message(&input, scope));
    }
    Ok((messages, prefix.items.total > TRACE_DETAIL_BLOCKS))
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
    Ok(journal_frontier(connection, i64::MAX as u64)?
        .map(|p| CheckpointId::new(p.header.checkpoint)))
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
) -> Result<Vec<crate::projection::ProjectionRecord>, ConversationStoreError> {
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
) -> Result<Vec<crate::projection::ProjectionRecord>, ConversationStoreError> {
    let frontier = selected_frontier(connection, selection)?;
    timeline_prefix(connection, after, limit, frontier, budget)
}
pub fn timeline_prefix(
    connection: &Connection,
    after: ProjectionActivationId,
    limit: usize,
    frontier: u64,
    budget: usize,
) -> Result<Vec<crate::projection::ProjectionRecord>, ConversationStoreError> {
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
        let activation = activation_at(connection, ProjectionActivationId(id))?;
        let stored = pages::open(connection, &activation.checkpoint_id)?;
        let manifest = &stored.header;
        validate_position(
            connection,
            &activation,
            &manifest.read_cut,
            manifest.base_frontier,
        )?;
        if !stored.published
            || (manifest.read_cut.projection_activation.0 == id - 1
                && manifest.expected_head.as_ref().map(CheckpointId::as_str)
                    != predecessor.as_ref().map(|p| p.checkpoint.as_str()))
        {
            return Err(invalid(
                "missing historical projection predecessor or publication",
            ));
        }
        let value = crate::projection::ProjectionRecord {
            activation,
            fingerprint: stored.fingerprint,
            bytes: manifest.bytes,
            pages: manifest.pages,
        };
        let bytes = crate::context_resources::bounded_encoded_len(
            &value,
            ResourceLimits::default().total_bytes,
        )?;
        if bytes > remaining {
            if page.is_empty() {
                return Err(invalid("projection timeline header exceeds page budget"));
            }
            break;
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
    validate_completion(&checkpoint.activation, &completed)?;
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

pub(super) fn accepted_fragment_count(
    connection: &Connection,
    operation: &CompactionOperationId,
) -> Result<u32, ConversationStoreError> {
    let accepted: Option<Option<i64>> = connection.query_row(
        "SELECT CASE WHEN typeof(json_extract(event_json,'$.event.accepted_fragments'))='integer' THEN json_extract(event_json,'$.event.accepted_fragments') END FROM entries INDEXED BY entries_journal_compaction_operation_kind_idx WHERE conversation_id=rustx_conversation_row() AND event_operation_id=?1 AND event_kind='compaction_chunk_accepted' ORDER BY wire_sequence DESC LIMIT 1",
        [operation.as_str()], |row| row.get(0),
    ).optional().map_err(|error| storage(error.to_string()))?;
    match accepted {
        None => Ok(0),
        Some(value) => value
            .and_then(|value| u32::try_from(value).ok())
            .filter(|count| *count > 0)
            .ok_or_else(|| invalid("invalid durable compaction fragment count")),
    }
}

pub(super) fn restart_evidence(
    connection: &Connection,
    scope: &ConversationId,
    operation: &CompactionOperationId,
) -> Result<crate::projection::CompactionRestartEvidence, ConversationStoreError> {
    let accepted_fragments = accepted_fragment_count(connection, operation)?;
    let committed =
        if let Some((completed, activation, _)) = completed_operation(connection, operation)? {
            let checkpoint = activated(connection, activation.0)?;
            validate_completion(&checkpoint.activation, &completed)?;
            if completed.conversation_id != *scope {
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
    let checked = super::compaction_resources::validate(
        connection,
        scope,
        &value.read_cut,
        ResourceLimits::default(),
        None,
    )?;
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
    compile_checkpoint(value, |source, required| {
        checked.dependency(source, required)
    })?;
    if let Some(metadata) = &value.summary_metadata {
        validate_summary_metadata(connection, &checked, value, metadata)?;
    }
    Ok(())
}

fn validate_summary_metadata(
    connection: &Connection,
    checked: &super::compaction_resources::ValidatedCut<'_>,
    value: &CheckpointCandidate,
    metadata: &rustx_types::message::types::CompactionSummaryMetadata,
) -> Result<(), ConversationStoreError> {
    let failure = |e: std::io::Error| invalid(e.to_string());
    let index = crate::compaction_coverage::SummarySources::new().map_err(failure)?;
    let mut missing_reads = metadata.read_files().len();
    let mut missing_writes = metadata.modified_files().len();
    let mut observe = |physical: &rustx_types::message::types::CompactionSummaryMetadata| {
        for path in physical.read_files() {
            if metadata.modified_files().binary_search(path).is_err() {
                if metadata.read_files().binary_search(path).is_err() {
                    return Err(invalid("missing cumulative read path"));
                }
                if index.observe_path(path, false).map_err(failure)? {
                    missing_reads -= 1;
                }
            }
        }
        for path in physical.modified_files() {
            if metadata.modified_files().binary_search(path).is_err() {
                return Err(invalid("missing cumulative modified path"));
            }
            if index.observe_path(path, true).map_err(failure)? {
                missing_writes -= 1;
            }
        }
        Ok(())
    };

    for item in value.items.iter() {
        let item = item?;
        if let CheckpointMessage::Derived(derived) = &item.message
            && derived
                .transformations
                .contains(&rustx_types::model::projected::SemanticTransformation::Summary)
        {
            for source in derived.checkpoint_sources.try_iter() {
                let source = source.map_err(failure)?;
                if !index.parent(&source).map_err(failure)? {
                    continue;
                }
                let parent = pages::open(connection, &source.checkpoint_id)?;
                if let Some(metadata) = parent.inspect::<0>(connection)?.summary_metadata {
                    #[cfg(any(test, feature = "test-hooks"))]
                    METADATA_DECODES.with(|n| n.set(n.get() + 1));
                    observe(&metadata)?;
                }
            }
            for source in derived.sources.try_iter() {
                let source = source.map_err(failure)?;
                if !index.original(&source).map_err(failure)? {
                    continue;
                }
                let dependency = checked.dependency(&source, true)?;
                if dependency.reference != source {
                    return Err(invalid("changed metadata source"));
                }
                let message = dependency
                    .body
                    .ok_or_else(|| invalid("missing trusted metadata source"))?;
                let physical = rustx_types::context::compaction_metadata::retired_span_metadata(
                    std::slice::from_ref(&message),
                );
                observe(&physical)?;
            }
        }
    }
    if missing_reads != 0 || missing_writes != 0 {
        return Err(invalid("untrusted cumulative file-operation metadata"));
    }
    Ok(())
}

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

#[allow(clippy::too_many_lines)]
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
    let (bytes, fingerprint) = input.candidate.encoded_identity();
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
        let cut = super::compaction_resources::cut(transaction, scope, None)?;
        super::compaction_resources::validate(
            transaction,
            scope,
            &cut,
            ResourceLimits::default(),
            None,
        )?;
        compile_history(transaction, scope, cut.ledger, Some(existing))?;
    } else {
        if actual.as_ref().is_some_and(|p| {
            p.activation.activation > input.candidate.read_cut.projection_activation
        }) {
            return Err(ConversationStoreError::ProjectionHeadChanged);
        }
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
        pages::store(
            transaction,
            scope,
            &input.candidate,
            bytes,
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
    let catalog = super::request::configuration::persist_direct_catalog(
        transaction,
        scope.as_str(),
        &input.direct,
    )?;
    let directory_state = input.code_mode.map(|directory| crate::CodeModeState {
        initial: directory.clone(),
        communicated: directory,
    });
    transaction
        .execute_cached(
            "UPDATE conversations SET record=json_set(record,'$.tools',json_object('code_mode',json(?1),'tool_mode',json(?2),'catalog_digest',?3))
             WHERE rowid=rustx_conversation_row()",
            [encode(&directory_state, "Code Mode directory")?, encode(&input.direct.mode, "tool mode")?, catalog],
        )
        .map_err(|error| sqlite_error(&error, "reset Code Mode directory"))?;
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
) -> Result<HistoricalModelInput, ConversationStoreError> {
    native_history(connection, scope, owner, false).map(|(history, _)| history)
}

fn current_publication(
    connection: &Connection,
    cut: &ResourceReadCut,
) -> Result<Option<Publication>, ConversationStoreError> {
    let current = publication_at(connection, i64::MAX as u64)?;
    if current.as_ref().map_or(0, |p| p.header.id) != cut.projection_activation.0
        || current
            .as_ref()
            .is_some_and(|p| p.header.journal > cut.journal.0 || p.header.ledger > cut.ledger.0)
    {
        return Err(invalid("incompatible current projection boundary"));
    }
    Ok(current)
}

fn history_head(
    connection: &Connection,
    publication: Option<&Publication>,
) -> Result<Option<(ProjectionActivation, pages::Stored)>, ConversationStoreError> {
    let Some(publication) = publication else {
        return Ok(None);
    };
    let activation = activation_content(connection, publication)?;
    let stored = pages::open(connection, &activation.checkpoint_id)?;
    validate_position(
        connection,
        &activation,
        &stored.header.read_cut,
        stored.header.base_frontier,
    )?;
    Ok(Some((activation, stored)))
}

pub(super) struct VerifiedOriginals {
    epoch: u64,
    fingerprint: String,
    originals: Arc<super::history::CheckpointOriginals>,
}

pub(super) fn history_originals(
    connection: &Connection,
    owner: Option<&super::history_cache::Owner>,
) -> Result<Option<Arc<super::history::CheckpointOriginals>>, ConversationStoreError> {
    let current = journal_frontier(connection, i64::MAX as u64)?;
    let Some((activation, stored)) = history_head(connection, current.as_ref())? else {
        return Ok(None);
    };
    if !stored.published {
        return Err(invalid("unpublished checkpoint"));
    }
    let generation = activation.activation.0;
    let load = || {
        super::history::CheckpointOriginals::verified(&stored.candidate(connection)?, generation)
    };
    let Some(owner) = owner else {
        return load().map(Some);
    };
    let Some(epoch) = owner.stable_epoch(connection)? else {
        return load().map(Some);
    };
    let mut slot = owner
        .originals
        .lock()
        .map_err(|_| storage("checkpoint originals owner"))?;
    if let Some(cached) = slot.as_ref()
        && cached.epoch == epoch
        && cached.originals.id == activation.checkpoint_id
        && cached.originals.generation == generation
        && cached.fingerprint == stored.fingerprint
    {
        return Ok(Some(Arc::clone(&cached.originals)));
    }
    let originals = load()?;
    *slot = Some(VerifiedOriginals {
        epoch,
        fingerprint: stored.fingerprint,
        originals: Arc::clone(&originals),
    });
    Ok(Some(originals))
}

/// Auxiliary reads may run while a primary Tool batch is still executing.
/// Select the prefix before the earliest unresolved Tail call, using the native
/// occurrence index in the same snapshot. Primary compilation remains strict.
pub fn auxiliary_history(
    connection: &Connection,
    scope: &ConversationId,
    owner: &super::history_cache::Owner,
) -> Result<(HistoricalModelInput, ResourceReadCut), ConversationStoreError> {
    native_history(connection, scope, owner, true)
}

pub(super) struct CachedHistory {
    epoch: u64,
    history: HistoricalModelInput,
    frozen: super::request::input::FrozenHistory,
}

fn native_history(
    connection: &Connection,
    scope: &ConversationId,
    owner: &super::history_cache::Owner,
    auxiliary: bool,
) -> Result<(HistoricalModelInput, ResourceReadCut), ConversationStoreError> {
    let mut cut = super::compaction_resources::cut(connection, scope, Some(owner))?;
    let current = current_publication(connection, &cut)?;
    let epoch = owner.capture(connection)?;
    let mut slot = owner
        .history
        .lock()
        .map_err(|_| storage("native selected history owner"))?;
    let load = || {
        let checkpoint = history_head(connection, current.as_ref())?;
        let history = stored_prefix(connection, scope, checkpoint.as_ref())?;
        let frozen = super::request::input::FrozenHistory::checkpoint(&history)?;
        Ok::<_, ConversationStoreError>((history, frozen))
    };
    let (mut history, mut frozen) = match slot.as_ref() {
        Some(CachedHistory {
            epoch: prior,
            history,
            frozen,
        }) if epoch != u64::MAX
            && *prior == epoch
            && history.cut.activation == cut.projection_activation
            && history.cut.ledger <= cut.ledger =>
        {
            (history.clone(), frozen.clone())
        }
        _ => load()?,
    };
    if auxiliary
        && let Some(&(pending, _, _)) = super::canonical::tools::pending(
            connection,
            history.cut.base_frontier.0,
            cut.ledger.0,
            Some(1),
        )?
        .first()
    {
        cut.ledger = LedgerFrontier(
            pending
                .checked_sub(1)
                .ok_or_else(|| invalid("invalid pending Tool ledger"))?,
        );
        if current
            .as_ref()
            .is_some_and(|p| p.header.ledger > cut.ledger.0)
        {
            return Err(invalid("incompatible historical projection boundary"));
        }
        if history.cut.ledger > cut.ledger {
            (history, frozen) = load()?;
        }
    }
    append_history_delta(connection, scope, cut.ledger, &mut history, Some(owner))?;
    owner
        .frontier
        .store(cut.ledger.0, std::sync::atomic::Ordering::Release);
    owner
        .journal_frontier
        .store(cut.journal.0, std::sync::atomic::Ordering::Release);
    frozen.extend(&history.input_manifest)?;
    *slot = Some(CachedHistory {
        epoch,
        history: history.clone(),
        frozen,
    });
    Ok((history, cut))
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
    history: &mut HistoricalModelInput,
    pending: &mut PendingTailCalls,
    bodies: &rustx_conversation::bodies::CanonicalBodies,
    message: rustx_types::message::types::MessageBlock,
) -> Result<(), ConversationStoreError> {
    use rustx_types::model::projected::FrozenModelInput;
    let index = u32::try_from(history.input_manifest.len())
        .map_err(|_| invalid("request occurrence overflow"))?;
    let value = bodies.share(message);
    history
        .input_manifest
        .append_history(scope, value.clone())
        .map_err(|error| storage(error.to_string()))?;
    let FrozenModelInput::Original(reference) = history.input_manifest.get(index as usize).unwrap()
    else {
        unreachable!()
    };
    let reference = reference.clone();
    let rustx_types::model::input::ModelInputMessage::Canonical(message) = value.as_ref() else {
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

pub(super) fn visit_history_tail(
    connection: &Connection,
    mut after: LedgerFrontier,
    through: LedgerFrontier,
    sql: &str,
    mut visit: impl FnMut(&rusqlite::Row<'_>) -> Result<(), ConversationStoreError>,
) -> Result<(), ConversationStoreError> {
    let failed = |e: rusqlite::Error| sqlite_error(&e, e.to_string());
    let mut query = connection.prepare_cached(sql).map_err(failed)?;
    let mut rows = query.query(params![after.0, through.0]).map_err(failed)?;
    while let Some(row) = rows.next().map_err(failed)? {
        let position: u64 = row.get(0).map_err(failed)?;
        if after.0.checked_add(1) != Some(position) {
            return Err(invalid("noncontiguous historical Tail"));
        }
        visit(row)?;
        after = LedgerFrontier(position);
    }
    if after != through {
        return Err(invalid("incomplete historical Tail at frozen cut"));
    }
    Ok(())
}

fn append_history_delta(
    connection: &Connection,
    scope: &ConversationId,
    through: LedgerFrontier,
    history: &mut HistoricalModelInput,
    cache: Option<&super::history_cache::Owner>,
) -> Result<(), ConversationStoreError> {
    let local_bodies;
    let bodies = if let Some(owner) = cache {
        &owner.bodies
    } else {
        local_bodies = rustx_conversation::bodies::CanonicalBodies::default();
        &local_bodies
    };
    let mut pending = std::collections::BTreeMap::new();
    visit_history_tail(
        connection,
        history.cut.ledger,
        through,
        "SELECT message_ordinal, message_id, resolved_message_json FROM canonical_messages
         WHERE message_ordinal>?1 AND message_ordinal<=?2 ORDER BY message_ordinal",
        |row| {
            let (_, message) = super::compaction_resources::history_message(row)?;
            if !message.is_aborted_assistant() {
                append_history_message(scope, history, &mut pending, bodies, message)?;
            }
            Ok(())
        },
    )?;
    if !pending.is_empty() {
        return Err(invalid(
            "canonical Tail ends inside an incomplete Tool batch",
        ));
    }
    if cache.is_some() && (history.cut.ledger != through || history.input_manifest.origin.is_none())
    {
        history.input_manifest.certify_selection();
    }
    history.cut.ledger = through;
    history.messages = history
        .input_manifest
        .messages_with_preparation(&history.messages);
    Ok(())
}

fn history_at(
    connection: &Connection,
    scope: &ConversationId,
    expected: &crate::projection::RequestHistoryCut,
) -> Result<HistoricalModelInput, ConversationStoreError> {
    let mut cut = super::compaction_resources::cut(connection, scope, None)?;
    if expected.ledger > cut.ledger || expected.activation != cut.projection_activation {
        return Err(invalid(
            "request history cut disagrees with projection authority",
        ));
    }
    cut.ledger = expected.ledger;
    let current = current_publication(connection, &cut)?;
    let checkpoint = history_head(connection, current.as_ref())?;
    if checkpoint.as_ref().map(|p| &p.0.checkpoint_id) != expected.checkpoint_id.as_ref()
        || checkpoint
            .as_ref()
            .map_or(LedgerFrontier(0), |p| p.1.header.base_frontier)
            != expected.base_frontier
    {
        return Err(invalid(
            "request history cut disagrees with projection authority",
        ));
    }
    let mut history = stored_prefix(connection, scope, checkpoint.as_ref())?;
    append_history_delta(connection, scope, cut.ledger, &mut history, None)?;
    Ok(history)
}

fn compile_history(
    connection: &Connection,
    scope: &ConversationId,
    through: LedgerFrontier,
    checkpoint: Option<&ProjectionCheckpoint>,
) -> Result<HistoricalModelInput, ConversationStoreError> {
    let selected = checkpoint
        .map(|p| -> Result<_, ConversationStoreError> {
            validate_current_dependencies(connection, scope, &p.candidate)?;
            let resolve =
                super::compaction_resources::dependencies(connection, scope, &p.candidate.read_cut);
            let compiled = compile_checkpoint(&p.candidate, resolve)?;
            Ok(CompiledHead {
                activation: &p.activation,
                base: p.candidate.base_frontier,
                fingerprint: &p.fingerprint,
                compiled,
                evidence: None,
            })
        })
        .transpose()?;
    let mut history = history_prefix(scope, selected)?;
    append_history_delta(connection, scope, through, &mut history, None)?;
    Ok(history)
}

struct CompiledHead<'a> {
    activation: &'a ProjectionActivation,
    base: LedgerFrontier,
    fingerprint: &'a str,
    compiled: rustx_types::context::checkpoint::CompiledCheckpoint,
    evidence: Option<crate::projection::CheckpointEvidence>,
}

fn stored_prefix(
    connection: &Connection,
    scope: &ConversationId,
    checkpoint: Option<&(ProjectionActivation, pages::Stored)>,
) -> Result<HistoricalModelInput, ConversationStoreError> {
    let selected = checkpoint
        .map(
            |(activation, stored)| -> Result<_, ConversationStoreError> {
                let (compiled, proof) = stored.compile(connection, scope)?;
                Ok(CompiledHead {
                    activation,
                    base: stored.header.base_frontier,
                    fingerprint: &stored.fingerprint,
                    compiled,
                    evidence: Some(proof),
                })
            },
        )
        .transpose()?;
    history_prefix(scope, selected)
}

fn history_prefix(
    scope: &ConversationId,
    checkpoint: Option<CompiledHead<'_>>,
) -> Result<HistoricalModelInput, ConversationStoreError> {
    use crate::projection::RequestHistoryCut;
    let mut input_manifest =
        rustx_types::model::selected_input::SelectedInputManifest::from_messages(
            scope,
            std::iter::empty(),
        );
    let mut tool_associations = crate::model::occurrence::ToolAssociationHistory::default();
    let base = checkpoint.as_ref().map_or(LedgerFrontier(0), |p| p.base);
    let mut evidence = None;
    let activation = checkpoint.as_ref().map(|p| p.activation);
    let checkpoint_fingerprint = checkpoint.as_ref().map(|p| Arc::from(p.fingerprint));
    if let Some(selected) = checkpoint {
        let compiled = selected.compiled;
        evidence = selected.evidence.map(Arc::new);
        let frozen = compiled.messages.freeze(scope);
        let mut origins = std::collections::HashMap::new();
        for tool in &compiled.tools {
            use rustx_types::model::projected::FrozenModelInput;
            let assistant = match frozen.get(tool.call.message.item_index as usize) {
                Some(FrozenModelInput::Original(source)) => source.clone(),
                Some(FrozenModelInput::Derived(derived)) => derived
                    .sources
                    .find(|source| source.message_id == tool.canonical_source.assistant_message_id)
                    .map_err(|_| invalid("unreadable Derived call source"))?
                    .ok_or_else(|| invalid("missing compiled Derived call source"))?,
                _ => return Err(invalid("missing compiled call")),
            };
            let call_index = tool.call.message.item_index;
            if let std::collections::hash_map::Entry::Vacant(entry) = origins.entry(call_index) {
                let message = compiled
                    .messages
                    .try_shared(call_index as usize)
                    .map_err(|e| storage(e.to_string()))?;
                entry.insert(crate::model::occurrence::native_origins(&message.view()));
            }
            tool_associations.push_back(crate::model::occurrence::HistoricalToolAssociation {
                call_message: call_index,
                call_block: tool.call.block.0,
                result_message: tool.result.item_index,
                source: crate::model::occurrence::CanonicalCallSource {
                    assistant,
                    block: tool.canonical_source.block_index,
                },
                wire_id: Some(crate::model::occurrence::ProviderWireCorrelationId(
                    tool.wire_id.to_string(),
                )),
                native_origins: Arc::clone(&origins[&call_index]),
            });
        }
        input_manifest = compiled.messages.into_manifest();
    }
    Ok(HistoricalModelInput {
        evidence,
        tool_associations,
        cut: RequestHistoryCut {
            ledger: base,
            checkpoint_id: activation.map(|p| p.checkpoint_id.clone()),
            activation: activation.map_or(ProjectionActivationId(0), |p| p.activation),
            base_frontier: base,
        },
        messages: input_manifest.messages(),
        input_manifest,
        checkpoint_fingerprint,
    })
}

pub fn install_lineage(
    transaction: &Transaction<'_>,
    scope: &ConversationId,
    checkpoints: &crate::projection::LineageProjections,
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
    for checkpoint in checkpoints.iter() {
        let checkpoint = checkpoint?;
        let candidate = &checkpoint.candidate;
        let (bytes, fingerprint) = candidate.encoded_identity();
        if candidate.read_cut.conversation_id != *scope
            || checkpoint.activation.destination_installation.is_none()
            || fingerprint != checkpoint.fingerprint
        {
            return Err(invalid("inherited projection scope or integrity mismatch"));
        }
        if candidate.prefix_coverage.is_some() {
            return Err(invalid(
                "inherited checkpoints cannot install source-native coverage authority",
            ));
        }
        let actual_cut = super::compaction_resources::cut(transaction, scope, None)?;
        let first = first_activation(transaction, &candidate.checkpoint_id)?;
        if checkpoint.activation.checkpoint_id != candidate.checkpoint_id
            || checkpoint.activation.activation.0
                != last.map_or(1, |a: ProjectionActivationId| a.0 + 1)
            || checkpoint.activation.ledger < previous_ledger
            || candidate.base_frontier > checkpoint.activation.ledger
            || checkpoint.activation.ledger > actual_cut.ledger
            || candidate.read_cut.ledger > checkpoint.activation.ledger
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
            pages::store(
                transaction,
                scope,
                candidate,
                bytes,
                &checkpoint.fingerprint,
                checkpoint.occupancy.as_ref(),
            )?;
        }
        let activation = &checkpoint.activation;
        let mut record = head_record(activation)?;
        record.installed_fingerprint = Some(&checkpoint.fingerprint);
        crate::records::entries::append_entry(
            transaction,
            scope,
            crate::records::entries::EntryContext::Head,
            "checkpoint_installed",
            Some(covered_position(transaction, candidate.base_frontier)?),
            0,
            &record,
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
        super::observation_projection::index(transaction, &checkpoint)?;
        last = Some(activation.activation);
        previous_checkpoint = Some(candidate.checkpoint_id.clone());
        previous_ledger = activation.ledger;
    }
    Ok(())
}

pub fn verify_lineage(
    connection: &Connection,
    checkpoints: &crate::projection::LineageProjections,
) -> Result<(), ConversationStoreError> {
    for expected in checkpoints.iter() {
        let expected = expected?;
        if activated(connection, expected.activation.activation.0)? != expected {
            return Err(invalid("immutable inherited projection bootstrap changed"));
        }
    }
    Ok(())
}

/// Current model input owns its Derived bodies. A parent checkpoint is an
/// immutable provenance dependency, not an instruction to replay its historical
/// selection or hydrate its retired Originals. Lineage installation validates
/// each retained historical checkpoint independently for subsequent forks.
pub fn validate_current_dependencies(
    connection: &Connection,
    scope: &ConversationId,
    value: &CheckpointCandidate,
) -> Result<(), ConversationStoreError> {
    crate::sqlite::auxiliary_lineage::validate_installed_reference(connection, scope, value)?;
    for item in value.items.iter() {
        let item = item?;
        validate_item_dependencies(connection, scope, value, &item)?;
    }
    Ok(())
}
fn validate_item_dependencies(
    connection: &Connection,
    scope: &ConversationId,
    value: &CheckpointCandidate,
    item: &rustx_types::context::checkpoint::CheckpointItem,
) -> Result<(), ConversationStoreError> {
    if let CheckpointMessage::Derived(derived) = &item.message {
        let failure = |e: std::io::Error| invalid(e.to_string());
        let verified = (derived.checkpoint_sources.len() > 1)
            .then(crate::compaction_coverage::SummarySources::new)
            .transpose()
            .map_err(failure)?;
        for source in derived.checkpoint_sources.try_iter() {
            let source = source.map_err(failure)?;
            if let Some(index) = &verified
                && !index.parent(&source).map_err(failure)?
            {
                continue;
            }
            if source.conversation_id != *scope {
                return Err(invalid("foreign checkpoint provenance"));
            }
            let activation = first_activation(connection, &source.checkpoint_id)?
                .ok_or_else(|| invalid("missing immutable checkpoint provenance"))?;
            let parent = pages::open(connection, &source.checkpoint_id)?;
            if parent.fingerprint != source.content_digest
                || activation > value.read_cut.projection_activation.0
            {
                return Err(invalid("corrupted or future checkpoint provenance"));
            }
            let published = activation_at(connection, ProjectionActivationId(activation))?;
            let inspected = parent.inspect::<0>(connection)?;
            if published.checkpoint_id != source.checkpoint_id
                || inspected.base_frontier > value.base_frontier
            {
                return Err(invalid(
                    "checkpoint provenance disagrees with its publication",
                ));
            }
            validate_position(
                connection,
                &published,
                &inspected.read_cut,
                inspected.base_frontier,
            )?;
        }
    }
    Ok(())
}

pub fn at_journal_cut(
    connection: &Connection,
    through: u64,
) -> Result<Option<ProjectionCheckpoint>, ConversationStoreError> {
    activation_at_journal_cut(connection, through)?
        .map(|activation| load_checkpoint(connection, activation))
        .transpose()
}

fn activation_at_journal_cut(
    connection: &Connection,
    through: u64,
) -> Result<Option<ProjectionActivation>, ConversationStoreError> {
    journal_frontier(connection, through)?
        .map(|p| activation_content(connection, &p))
        .transpose()
}

/// Certifies an unchanged native history plus explicit newly committed Context delta.
/// Any unsupported edit or mutation evidence uses the full independent validator.
pub(super) fn validate_warm_selection(
    connection: &Connection,
    scope: &ConversationId,
    snapshot: &crate::model::snapshot::RequestSnapshot,
    owner: &super::history_cache::Owner,
    epoch: u64,
) -> Result<Option<super::request::input::FrozenHistory>, ConversationStoreError> {
    use rustx_types::model::projected::FrozenModelInput;
    let Some(origin) = &snapshot.input.origin else {
        return Ok(None);
    };
    if owner.epoch.load(std::sync::atomic::Ordering::Acquire) != epoch
        || epoch == u64::MAX
        || !snapshot.selected_fingerprint_matches()
    {
        return Ok(None);
    }
    let slot = owner
        .history
        .lock()
        .map_err(|_| storage("native selected history owner"))?;
    let Some(CachedHistory {
        epoch: cached_epoch,
        history,
        frozen,
    }) = slot.as_ref()
    else {
        return Ok(None);
    };
    let Some(baseline) = &history.input_manifest.origin else {
        return Ok(None);
    };
    if *cached_epoch != epoch
        || history.cut != snapshot.history_cut
        || !Arc::ptr_eq(origin, baseline)
        || !snapshot
            .input
            .shares_frozen_prefix(history.input_manifest.root.as_ref())
        || snapshot.unresolved_output_carryover.is_some()
    {
        return Ok(None);
    }
    if (!history.tool_associations.is_empty() || !snapshot.tool_associations.is_empty())
        && !snapshot.tool_associations.certifies(origin, snapshot)
    {
        return Ok(None);
    }
    let mut seen = std::collections::BTreeSet::new();
    for index in history.input_manifest.len()..snapshot.input.len() {
        let FrozenModelInput::Original(reference) = &snapshot.input[index] else {
            return Ok(None);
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
    }
    for id in snapshot
        .request_context_ids
        .iter()
        .chain(snapshot.contributions.iter().map(|c| &c.message_id))
    {
        if !seen.contains(id) {
            return Ok(None);
        }
    }
    Ok(Some(frozen.clone()))
}

/// Validate selection without repeating any dynamic semantic transformation.
/// The frozen bodies remain Agent-owned; this checks their immutable history origins and order.
#[allow(clippy::too_many_lines)]
pub fn validate_request_selection(
    connection: &Connection,
    scope: &ConversationId,
    snapshot: &crate::model::snapshot::RequestSnapshot,
) -> Result<(), ConversationStoreError> {
    use rustx_types::model::{input::ModelInputMessage, projected::FrozenModelInput};
    #[cfg(any(test, feature = "test-hooks"))]
    let _stage = crate::sqlite::query_work::time_stage("full_validation");
    let history = history_at(connection, scope, &snapshot.history_cut)?;
    let historical_len = history.messages.len();
    let mut expected = history.messages;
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
        if expected.canonical_position(&id).is_some() {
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
                    .canonical_position(id)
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
    for (actual, expected) in snapshot.input.iter().zip(expected.try_shared_iter()) {
        let expected = expected.map_err(|e| storage(e.to_string()))?;
        let valid = match (actual, expected.as_ref()) {
            (FrozenModelInput::Original(reference), ModelInputMessage::Canonical(message)) => {
                reference == &rustx_types::model::projected::CanonicalMessageRef::of(scope, message)
            }
            (FrozenModelInput::Derived(derived), ModelInputMessage::Canonical(message)) => {
                derived.sources.single()
                    == Some(&rustx_types::model::projected::CanonicalMessageRef::of(
                        scope, message,
                    ))
                    && derived.checkpoint_sources.is_empty()
                    && rustx_types::model::transformations::valid(
                        &rustx_types::model::projected::ProjectedMessage::from(message),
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
                actual == expected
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
    Ok(journal_frontier(connection, through)?.map(|p| p.header.id))
}

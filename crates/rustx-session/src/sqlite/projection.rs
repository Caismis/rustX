//! The checkpoint transaction is the sole historical projection mutation boundary.

mod coverage;
mod pages;
mod store;
#[cfg(test)]
mod tests;
use super::request::input::FrozenHistory;
use super::{
    Connection, OptionalExtension, StoreError, Transaction, decode, encode, nonnegative, params,
    seq_to_i64, sqlite_error, storage,
};
use crate::observation::ObservationReadCut;
use crate::projection::{
    HistoricalModelInput, ProjectionCheckpoint, ProjectionCommitInput, ProjectionCommitReceipt,
    ProjectionOwner,
};
use crate::sqlite::statements::FixedStatements;
use rustx_events::types::{EphemeralObservation, RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{AttemptId, CheckpointId, CompactionOperationId, ConversationId, EventId};
use rustx_model::context::checkpoint::{
    CheckpointCandidate, CheckpointMessage, OriginActivation, ProjectionActivation,
    ProjectionActivationId, compile_checkpoint,
};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use {
    crate::context_resources::ResourceLimits,
    rustx_model::context::resources::{JournalFrontier, LedgerFrontier, ResourceReadCut},
};

fn invalid(message: impl Into<String>) -> StoreError {
    StoreError::InvalidReference(message.into())
}
fn digest(bytes: &str) -> String {
    format!("{:x}", Sha256::digest(bytes.as_bytes()))
}

pub const OWNER_KIND_SQL: &str = "SELECT wire_sequence FROM entries INDEXED BY entries_kind WHERE conversation_id=rustx_conversation_row() AND kind_code=?1 AND wire_sequence IS NOT NULL ORDER BY wire_sequence DESC LIMIT 1";

pub fn owner(
    connection: &Connection,
    expected: Option<&AttemptId>,
) -> Result<ProjectionOwner, StoreError> {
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
            let event = super::journal::find_event_at_sequence(
                connection,
                nonnegative(sequence, "execution fence")?,
            )?
            .ok_or_else(|| storage("missing projection execution fence"))?;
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
pub fn header_digest(header: &EligibilityHeader) -> Result<String, StoreError> {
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
) -> Result<EligibilityHeader, StoreError> {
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
    #[serde(skip_serializing_if = "Option::is_none")]
    read_cut: Option<ObservationReadCut>,
}

pub(super) fn encode_head(
    activation: &ProjectionActivation,
    operation_fingerprint: &str,
    read_cut: Option<ObservationReadCut>,
) -> Result<String, StoreError> {
    let mut record = head_record(activation)?;
    record.operation_fingerprint = Some(operation_fingerprint);
    record.read_cut = read_cut;
    encode(&record, "checkpoint head")
}

fn head_record(activation: &ProjectionActivation) -> Result<HeadRecord<'_>, StoreError> {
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
        read_cut: None,
    })
}

fn covered_position(connection: &Connection, base: LedgerFrontier) -> Result<u64, StoreError> {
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

pub(super) fn inherited_count_digest(history: &str, count: u64) -> String {
    digest(&format!(
        "rustx-installed-projection-prefix\n{history}\n{count}"
    ))
}
fn inherited_count(connection: &Connection) -> Result<u64, StoreError> {
    let (initialized, seed): (bool, Option<String>) = connection
        .query_row_cached(
            "SELECT record->>'$.initialized',record->'$.seed' FROM conversations WHERE rowid=rustx_conversation_row()",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| sqlite_error(&e, e.to_string()))?;
    installed_count(initialized, seed)
}

fn installed_count(initialized: bool, seed: Option<String>) -> Result<u64, StoreError> {
    #[derive(serde::Deserialize)]
    struct Boundary {
        history_digest: String,
        projection_count: u64,
        projection_digest: String,
    }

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
#[must_use]
pub fn completion_query() -> &'static str {
    "SELECT wire_sequence,completion_conv_id,activation_id,checkpoint_id,generation FROM compaction_completions WHERE conversation_id=rustx_conversation_row() AND wire_sequence<=?1 ORDER BY wire_sequence DESC LIMIT 1"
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
) -> Result<Option<CompletionEvidence>, StoreError> {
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
    ) -> Result<Self, StoreError> {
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
    inherited: u64,
) -> Result<Option<Publication>, StoreError> {
    let completion = completion_at(connection, through)?;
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
) -> Result<Option<Publication>, StoreError> {
    frontier_at(connection, through, inherited_count(connection)?)
}

fn frontier_at(
    connection: &Connection,
    through: u64,
    inherited: u64,
) -> Result<Option<Publication>, StoreError> {
    let current = publication_at(connection, through, inherited)?;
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
) -> Result<u64, StoreError> {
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
) -> Result<(), StoreError> {
    if id.0 > 0 && selected_frontier(connection, Some((ledger, journal, id)))? != id.0 {
        return Err(invalid("incompatible historical projection boundary"));
    }
    Ok(())
}

pub fn activation_at(
    connection: &Connection,
    id: ProjectionActivationId,
) -> Result<ProjectionActivation, StoreError> {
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
) -> Result<ProjectionActivation, StoreError> {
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
) -> Result<ProjectionCheckpoint, StoreError> {
    load_checkpoint(
        connection,
        activation_at(connection, ProjectionActivationId(activation))?,
    )
}

pub(super) fn load_checkpoint(
    connection: &Connection,
    activation: ProjectionActivation,
) -> Result<ProjectionCheckpoint, StoreError> {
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
) -> Result<(), StoreError> {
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
) -> Result<(), StoreError> {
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
) -> Result<(Vec<crate::observation::trace::TraceRequestMessage>, bool), StoreError> {
    use crate::observation::trace::{bounds::TRACE_DETAIL_BLOCKS, request::request_message};
    use rustx_model::input::ModelInputMessage;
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
        "SELECT event_json->>'$.operation_id'=?1 FROM entries WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?2 AND context=3",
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

fn first_activation(connection: &Connection, id: &CheckpointId) -> Result<Option<u64>, StoreError> {
    connection
        .query_row_cached(
            "SELECT a.activation FROM checkpoint_documents d JOIN checkpoint_heads a ON a.position=d.position AND a.conversation_id=d.scope WHERE d.checkpoint_id=?1 AND d.scope=rustx_conversation_row() AND a.checkpoint_id=d.checkpoint_id",
            [id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))
}

pub fn latest_activation(connection: &Connection) -> Result<u64, StoreError> {
    connection
        .query_row_cached(
            "SELECT activation FROM checkpoint_heads ORDER BY activation DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map(Option::unwrap_or_default)
        .map_err(|error| sqlite_error(&error, error.to_string()))
}

pub fn head(connection: &Connection) -> Result<Option<ProjectionCheckpoint>, StoreError> {
    at_journal_cut(connection, i64::MAX as u64)
}

pub fn current_checkpoint_id(connection: &Connection) -> Result<Option<CheckpointId>, StoreError> {
    Ok(journal_frontier(connection, i64::MAX as u64)?
        .map(|p| CheckpointId::new(p.header.checkpoint)))
}
pub fn checkpoint(
    connection: &Connection,
    id: &CheckpointId,
) -> Result<ProjectionCheckpoint, StoreError> {
    let activation = first_activation(connection, id)?
        .ok_or_else(|| invalid(format!("missing checkpoint {id}")))?;
    activated(connection, activation)
}
pub fn timeline(
    connection: &Connection,
    after: ProjectionActivationId,
    limit: usize,
) -> Result<Vec<crate::projection::ProjectionRecord>, StoreError> {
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
) -> Result<crate::projection::ProjectionTimelinePage, StoreError> {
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
) -> Result<Vec<crate::projection::ProjectionRecord>, StoreError> {
    let frontier = selected_frontier(connection, selection)?;
    timeline_prefix(connection, after, limit, frontier, budget)
}
pub fn timeline_prefix(
    connection: &Connection,
    after: ProjectionActivationId,
    limit: usize,
    frontier: u64,
    budget: usize,
) -> Result<Vec<crate::projection::ProjectionRecord>, StoreError> {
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
            pages: manifest.bytes.div_ceil(pages::PAGE_BYTES),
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
) -> Result<Option<(RuntimeEventEnvelope, ProjectionActivationId, String)>, StoreError> {
    let conv_key: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    let row = connection.query_row_cached(
        concat!(
            "SELECT e.wire_sequence,e.wire_conversation_id,e.event_id,e.attempt_num,e.attempt_id,e.turn_num,e.turn_id,e.event_timestamp,",
            "CASE WHEN octet_length(e.event_json)<=1048576 THEN e.event_json END,",
            "CASE WHEN octet_length(e.record->>'$.operation_fingerprint')=64 THEN e.record->>'$.operation_fingerprint' END ",
            "FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence ",
            "WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=5 AND r.ref_key=?1 AND r.kind_code=",
            journal_key!(compaction_completed), " ORDER BY r.wire_sequence DESC LIMIT 1"
        ),
        [id.as_str()],
        |row| Ok((
            row.get::<_, u64>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<i64>>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, Option<i64>>(5)?,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, String>(7)?,
            row.get::<_, Option<String>>(8)?,
            row.get::<_, Option<String>>(9)?,
        )),
    ).optional().map_err(|error| sqlite_error(&error, error.to_string()))?;
    row.map(|(seq, wire_conv, event_id, attempt_num, attempt_raw, turn_num, turn_raw, ts, json, fingerprint)| {
        let json = json.ok_or_else(|| invalid("oversized compaction completion"))?;
        let event = super::event_envelope::decode_envelope(
            &conv_key, seq, wire_conv, event_id, attempt_num, attempt_raw, turn_num, turn_raw, &ts, &json,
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
) -> Result<Option<ProjectionCommitReceipt>, StoreError> {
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
    completed.observation = super::observation_receipt::compaction(connection, &completed)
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
) -> Result<u32, StoreError> {
    let accepted: Option<Option<i64>> = connection.query_row(
        concat!("SELECT CASE WHEN typeof(json_extract(e.event_json,'$.accepted_fragments'))='integer' THEN json_extract(e.event_json,'$.accepted_fragments') END FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=5 AND r.ref_key=?1 AND r.kind_code=", journal_key!(compaction_chunk_accepted), " ORDER BY r.wire_sequence DESC LIMIT 1"),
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
) -> Result<crate::projection::CompactionRestartEvidence, StoreError> {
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
) -> Result<(), StoreError> {
    let checked = super::compaction_resources::validate(
        connection,
        scope,
        &value.read_cut,
        ResourceLimits::default(),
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
    metadata: &rustx_transcript::message::types::CompactionSummaryMetadata,
) -> Result<(), StoreError> {
    let failure = |e: std::io::Error| invalid(e.to_string());
    let index = crate::compaction_coverage::SummarySources::new().map_err(failure)?;
    let mut missing_reads = metadata.read_files().len();
    let mut missing_writes = metadata.modified_files().len();
    let mut observe = |physical: &rustx_transcript::message::types::CompactionSummaryMetadata| {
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
                .contains(&rustx_model::projected::SemanticTransformation::Summary)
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
                let physical = rustx_model::context::compaction_metadata::retired_span_metadata(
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

#[allow(clippy::too_many_lines)]
pub fn commit(
    guard: &super::ConnectionOwner,
    transaction: &crate::sqlite::WriteTx<'_, '_>,
    scope: &ConversationId,
    mut input: ProjectionCommitInput,
    mut stage: impl FnMut(super::CompactionFaultOperation) -> Result<(), StoreError>,
) -> Result<ProjectionCommitReceipt, StoreError> {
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
        return Err(StoreError::ProjectionHeadChanged);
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
        super::compaction_resources::validate(transaction, scope, &cut, ResourceLimits::default())?;
        compile_history(transaction, scope, cut.ledger, Some(existing))?;
    } else {
        if actual.as_ref().is_some_and(|p| {
            p.activation.activation > input.candidate.read_cut.projection_activation
        }) {
            return Err(StoreError::ProjectionHeadChanged);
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
    let tail = super::journal::read_tail(transaction, scope)?;
    stage(super::CompactionFaultOperation::BeforeContentInsert)?;
    if reactivated.is_none() {
        pages::store(
            transaction,
            scope,
            tail.next_position,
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
            .ok_or(StoreError::SequenceExhausted)?,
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
    let completed_journal = nonnegative(tail.through, "completion sequence")? + 1;
    let activation = ProjectionActivation {
        activation: activation_id,
        ledger: LedgerFrontier(tail.surface_revision),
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
        tail,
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
    stage(super::CompactionFaultOperation::AfterReceiptInsert)?;
    Ok(result)
}

// Model selection reads only the ledger, journal and installed prefix.
// Transcript and window coordinates belong to readers that consume them.
fn history_boundary(
    connection: &Connection,
) -> Result<(LedgerFrontier, Option<Publication>), StoreError> {
    let (ledger, journal, initialized, seed, latest) = connection
        .query_row_cached(
            "SELECT record->>'$.surface_revision',
                    record->>'$.event_seq',record->>'$.initialized',record->'$.seed',
                    (SELECT activation FROM checkpoint_heads ORDER BY activation DESC LIMIT 1)
             FROM conversations WHERE rowid=rustx_conversation_row()",
            [],
            |row| {
                Ok((
                    row.get::<_, u64>(0)?,
                    row.get::<_, u64>(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get::<_, Option<u64>>(4)?.unwrap_or_default(),
                ))
            },
        )
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    let current = publication_at(
        connection,
        i64::MAX as u64,
        installed_count(initialized, seed)?,
    )?;
    if current.as_ref().map_or(0, |p| p.header.id) != latest
        || current
            .as_ref()
            .is_some_and(|p| p.header.journal > journal || p.header.ledger > ledger)
    {
        return Err(invalid("incompatible current projection boundary"));
    }
    Ok((LedgerFrontier(ledger), current))
}

fn history_head(
    connection: &Connection,
    publication: Option<&Publication>,
) -> Result<Option<(ProjectionActivation, pages::Stored)>, StoreError> {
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

#[derive(Default)]
pub(super) struct ActiveSelection {
    version: Option<SelectionVersion>,
    prefix: Option<(HistoricalModelInput, FrozenHistory)>,
    checkpoint: Option<VerifiedOriginals>,
    verified_order: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct SelectionVersion {
    data: u64,
    revised: u64,
}

impl super::ConnectionOwner {
    pub(super) fn selection_version(
        &self,
        connection: &Connection,
    ) -> Result<Option<SelectionVersion>, StoreError> {
        use std::sync::atomic::Ordering::Acquire;
        let revised = self.revised.load(Acquire);
        // A rolled-back savepoint has no corresponding SQLite mutation callback.
        // Never admit a replacement from the same lease as a changed source.
        if revised == self.lease_generation.load(Acquire) {
            return Ok(None);
        }
        // Reading data_version opens the main snapshot and detects other
        // connections' commits. Local source edits are tracked by the writer.
        Ok(Some(SelectionVersion {
            data: super::schema::version(connection, "PRAGMA main.data_version")?,
            revised,
        }))
    }

    pub(super) fn unchanged(&self, version: Option<SelectionVersion>) -> bool {
        version
            .is_some_and(|v| v.revised == self.revised.load(std::sync::atomic::Ordering::Acquire))
    }

    fn active_selection(
        &self,
        connection: &Connection,
    ) -> Result<std::sync::MutexGuard<'_, ActiveSelection>, StoreError> {
        let version = self.selection_version(connection)?;
        let mut active = self
            .selected
            .lock()
            .map_err(|_| storage("active selection poisoned"))?;
        if version.is_none() || active.version != version {
            *active = ActiveSelection {
                version,
                ..ActiveSelection::default()
            };
        }
        Ok(active)
    }

    pub(super) fn validate_fork_order(&self, connection: &Connection) -> Result<(), StoreError> {
        if self.fork.is_some() && !self.active_selection(connection)?.verified_order {
            self.ledger_segments(connection)?;
        }
        Ok(())
    }

    pub(super) fn ledger_segments(
        &self,
        connection: &Connection,
    ) -> Result<Vec<super::history::LedgerSegment>, StoreError> {
        let Some(row) = self.fork else {
            return super::history::load_ledger_segments(connection, None);
        };
        let mut active = self.active_selection(connection)?;
        let segments =
            super::history::load_ledger_segments(connection, active.verified_order.then_some(row))?;
        active.verified_order = segments.last().is_some_and(|segment| segment.row == row);
        Ok(segments)
    }
}

struct VerifiedOriginals {
    fingerprint: String,
    originals: Arc<crate::projection::CheckpointOriginals>,
}

pub(super) fn history_originals(
    connection: &Connection,
    through: Option<u64>,
    owner: Option<&super::ConnectionOwner>,
) -> Result<Option<Arc<crate::projection::CheckpointOriginals>>, StoreError> {
    let current = match through {
        Some(sequence) => journal_frontier(connection, sequence)?,
        None => history_boundary(connection)?.1,
    };
    let Some((activation, stored)) = history_head(connection, current.as_ref())? else {
        return Ok(None);
    };
    if !stored.published {
        return Err(invalid("unpublished checkpoint"));
    }
    let generation = activation.activation.0;
    let load = || {
        crate::projection::CheckpointOriginals::verified(&stored.candidate(connection)?, generation)
    };
    let Some(owner) = owner else {
        return load().map(Some);
    };
    let mut active = owner.active_selection(connection)?;
    if let Some(cached) = &active.checkpoint
        && cached.originals.id == activation.checkpoint_id
        && cached.originals.generation == generation
        && cached.fingerprint == stored.fingerprint
    {
        return Ok(Some(Arc::clone(&cached.originals)));
    }
    let originals = load()?;
    active.checkpoint = Some(VerifiedOriginals {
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
    owner: &super::ConnectionOwner,
) -> Result<(HistoricalModelInput, ResourceReadCut), StoreError> {
    let history = native_history(connection, scope, owner, HistoryEnd::Auxiliary)?;
    let reading = super::reading::cut(connection, scope)?;
    let cut = ResourceReadCut {
        conversation_id: scope.clone(),
        ledger: history.cut.ledger,
        journal: JournalFrontier(reading.journal),
        transcript: rustx_transcript::durable::canonical::TranscriptCursor::new(reading.transcript),
        projection_activation: history.cut.activation,
    };
    Ok((history, cut))
}

#[derive(Clone, Copy)]
enum HistoryEnd {
    Current,
    Request(crate::working_set::SurfaceRevision),
    Auxiliary,
    BeforeTools(u64),
}

impl crate::SessionReader {
    pub fn tool_input(&self, order: &crate::ToolOrder) -> Result<HistoricalModelInput, StoreError> {
        if order.conversation != self.conversation_id {
            return Err(invalid("foreign tool batch"));
        }
        self.read_transaction(|tx| {
            native_history(
                tx,
                &self.conversation_id,
                &self.conn,
                HistoryEnd::BeforeTools(order.ledger_position),
            )
        })
    }
}

fn native_history(
    connection: &Connection,
    scope: &ConversationId,
    owner: &super::ConnectionOwner,
    end: HistoryEnd,
) -> Result<HistoricalModelInput, StoreError> {
    let mut active = owner.active_selection(connection)?;
    let (mut ledger, current) = if matches!(&active.prefix, Some((history,_)) if history.cut.activation.0 == 0)
    {
        let ledger = match end {
            HistoryEnd::Request(revision) => LedgerFrontier(revision.get()),
            _ => LedgerFrontier(connection.query_row_cached(
                "SELECT record->>'$.surface_revision' FROM conversations WHERE rowid=rustx_conversation_row()",
                [], |row| row.get(0),
            ).map_err(|error| sqlite_error(&error, "read ledger frontier"))?),
        };
        (ledger, None)
    } else {
        history_boundary(connection)?
    };
    let activation = ProjectionActivationId(current.as_ref().map_or(0, |p| p.header.id));
    let load = || {
        let checkpoint = history_head(connection, current.as_ref())?;
        stored_prefix(connection, scope, checkpoint.as_ref())
    };
    let (mut history, mut frozen) = match &active.prefix {
        Some((history, frozen))
            if history.cut.activation == activation && history.cut.ledger <= ledger =>
        {
            (history.clone(), frozen.clone())
        }
        _ => load()?,
    };
    let before = match end {
        HistoryEnd::Current | HistoryEnd::Request(_) => None,
        HistoryEnd::BeforeTools(position) => Some(position),
        HistoryEnd::Auxiliary => super::canonical::tools::auxiliary_cut(
            connection,
            history.cut.base_frontier.0,
            ledger.0,
        )?,
    };
    if let Some(ordinal) = before {
        ledger = LedgerFrontier(
            ordinal
                .checked_sub(1)
                .ok_or_else(|| invalid("invalid pending Tool ledger"))?,
        );
        if current.as_ref().is_some_and(|p| p.header.ledger > ledger.0) {
            return Err(invalid("incompatible historical projection boundary"));
        }
        if history.cut.ledger > ledger {
            (history, frozen) = load()?;
        }
    }
    append_history_delta(connection, scope, ledger, &mut history, Some(owner))?;
    frozen.extend(&history.input_manifest)?;
    active.prefix = Some((history.clone(), frozen));
    Ok(history)
}

type PendingTailCalls = std::collections::BTreeMap<
    rustx_transcript::message::types::ToolCallOccurrenceRef,
    (
        u32,
        u32,
        rustx_model::projected::CanonicalMessageRef,
        rustx_identity::ToolCallId,
        rustx_identity::ToolId,
        Arc<Vec<[u8; 32]>>,
    ),
>;
fn append_history_message(
    scope: &ConversationId,
    history: &mut HistoricalModelInput,
    pending: &mut PendingTailCalls,
    bodies: &crate::working_set::bodies::CanonicalBodies,
    message: rustx_transcript::message::types::MessageBlock,
) -> Result<(), StoreError> {
    use rustx_model::projected::FrozenModelInput;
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
    let rustx_model::input::ModelInputMessage::Canonical(message) = value.as_ref() else {
        unreachable!()
    };
    match message {
        rustx_transcript::message::types::MessageBlock::Assistant(assistant) => {
            let origins = crate::model::occurrence::native_origins(&value.view());
            for (block, content) in assistant.content.iter().enumerate() {
                if let rustx_transcript::message::types::AssistantContentBlock::ToolCall(call) =
                    content
                {
                    let block = u32::try_from(block)
                        .map_err(|_| invalid("canonical call block overflow"))?;
                    let occurrence = rustx_transcript::message::types::ToolCallOccurrenceRef::new(
                        assistant.id.clone(),
                        rustx_transcript::message::types::ContentBlockIndex::new(block),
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
        rustx_transcript::message::types::MessageBlock::Tool(result) => {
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
        rustx_transcript::message::types::MessageBlock::User(_) => {}
    }
    Ok(())
}

pub(super) fn visit_history_tail(
    connection: &Connection,
    mut after: LedgerFrontier,
    through: LedgerFrontier,
    sql: &str,
    mut visit: impl FnMut(&rusqlite::Row<'_>) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    if after == through {
        return Ok(());
    }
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
    cache: Option<&super::ConnectionOwner>,
) -> Result<(), StoreError> {
    let local_bodies;
    let bodies = if let Some(owner) = cache {
        &owner.bodies
    } else {
        local_bodies = crate::working_set::bodies::CanonicalBodies::default();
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
    expected: &rustx_model::context::resources::RequestHistoryCut,
) -> Result<(HistoricalModelInput, FrozenHistory), StoreError> {
    let (_, current) = history_boundary(connection)?;
    if expected.activation.0 != current.as_ref().map_or(0, |p| p.header.id)
        || current
            .as_ref()
            .is_some_and(|p| p.header.ledger > expected.ledger.0)
    {
        return Err(invalid(
            "request history cut disagrees with projection authority",
        ));
    }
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
    let (mut history, frozen) = stored_prefix(connection, scope, checkpoint.as_ref())?;
    append_history_delta(connection, scope, expected.ledger, &mut history, None)?;
    Ok((history, frozen))
}

fn compile_history(
    connection: &Connection,
    scope: &ConversationId,
    through: LedgerFrontier,
    checkpoint: Option<&ProjectionCheckpoint>,
) -> Result<HistoricalModelInput, StoreError> {
    let selected = checkpoint
        .map(|p| -> Result<_, StoreError> {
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
    compiled: rustx_model::context::checkpoint::CompiledCheckpoint,
    evidence: Option<crate::projection::CheckpointEvidence>,
}

fn stored_prefix(
    connection: &Connection,
    scope: &ConversationId,
    checkpoint: Option<&(ProjectionActivation, pages::Stored)>,
) -> Result<(HistoricalModelInput, FrozenHistory), StoreError> {
    let selected = checkpoint
        .map(|(activation, stored)| -> Result<_, StoreError> {
            let (compiled, proof) = stored.compile(connection, scope)?;
            Ok(CompiledHead {
                activation,
                base: stored.header.base_frontier,
                fingerprint: &stored.fingerprint,
                compiled,
                evidence: Some(proof),
            })
        })
        .transpose()?;
    let history = history_prefix(scope, selected)?;
    let frozen = FrozenHistory::checkpoint(&history)?;
    Ok((history, frozen))
}

fn history_prefix(
    scope: &ConversationId,
    checkpoint: Option<CompiledHead<'_>>,
) -> Result<HistoricalModelInput, StoreError> {
    use rustx_model::context::resources::RequestHistoryCut;
    let mut input_manifest = rustx_model::selected_input::SelectedInputManifest::from_messages(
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
            use rustx_model::projected::FrozenModelInput;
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
    history: &str,
) -> Result<(), StoreError> {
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
        let actual_cut = super::compaction_resources::cut(transaction, scope)?;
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
        }
        let activation = &checkpoint.activation;
        let mut record = head_record(activation)?;
        record.installed_fingerprint = Some(&checkpoint.fingerprint);
        let position: u64 = transaction
            .query_row_cached(
                "INSERT INTO entries(context, kind, head, at, record)
             VALUES(3, 'checkpoint_installed', ?1, 0, ?2) RETURNING id",
                params![
                    covered_position(transaction, candidate.base_frontier)?,
                    encode(&record, "installed checkpoint")?,
                ],
                |row| row.get(0),
            )
            .map_err(|error| sqlite_error(&error, format!("install checkpoint: {error}")))?;
        transaction
            .execute_cached(
                "INSERT INTO checkpoints(conversation_id,activation,entry_id,checkpoint_id,ledger_frontier)
                 VALUES(rustx_conversation_row(),?1,?2,?3,?4)",
                params![
                    activation.activation.0,
                    position,
                    activation.checkpoint_id.as_str(),
                    activation.ledger.0,
                ],
            )
            .map_err(|error| sqlite_error(&error, format!("index installed checkpoint: {error}")))?;
        if first.is_none() {
            pages::store(
                transaction,
                scope,
                position,
                candidate,
                bytes,
                &checkpoint.fingerprint,
                checkpoint.occupancy.as_ref(),
            )?;
        }
        transaction
            .execute(
                "UPDATE conversations SET record=json_set(record,'$.seed.projection_count',?1,'$.seed.projection_digest',?2) WHERE rowid=rustx_conversation_row()",
                params![
                    seq_to_i64(activation.activation.0)?,
                    inherited_count_digest(history, activation.activation.0)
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
) -> Result<(), StoreError> {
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
) -> Result<(), StoreError> {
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
    item: &rustx_model::context::checkpoint::CheckpointItem,
) -> Result<(), StoreError> {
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
) -> Result<Option<ProjectionCheckpoint>, StoreError> {
    activation_at_journal_cut(connection, through)?
        .map(|activation| load_checkpoint(connection, activation))
        .transpose()
}

fn activation_at_journal_cut(
    connection: &Connection,
    through: u64,
) -> Result<Option<ProjectionActivation>, StoreError> {
    journal_frontier(connection, through)?
        .map(|p| activation_content(connection, &p))
        .transpose()
}

/// Certifies an unchanged native history plus explicit newly committed Context delta.
/// Any unsupported edit or mutation evidence uses the full independent validator.
pub(super) fn validate_warm_selection(
    connection: &Connection,
    context: &[rustx_transcript::message::types::MessageBlock],
    scope: &ConversationId,
    snapshot: &crate::model::snapshot::RequestSnapshot,
    owner: &super::ConnectionOwner,
    version: Option<SelectionVersion>,
) -> Result<Option<FrozenHistory>, StoreError> {
    use rustx_model::projected::FrozenModelInput;
    let Some(origin) = &snapshot.input.origin else {
        return Ok(None);
    };
    if !owner.unchanged(version) || !snapshot.selected_fingerprint_matches() {
        return Ok(None);
    }
    let active = owner
        .selected
        .lock()
        .map_err(|_| storage("active selection poisoned"))?;
    let Some((history, frozen)) = &active.prefix else {
        return Ok(None);
    };
    let Some(baseline) = &history.input_manifest.origin else {
        return Ok(None);
    };
    if active.version != version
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
    let start = history.input_manifest.len();
    if snapshot.input.len() != start + snapshot.contributions.len() {
        return Ok(None);
    }
    for (offset, contribution) in snapshot.contributions.iter().enumerate() {
        let FrozenModelInput::Original(reference) = &snapshot.input[start + offset] else {
            return Ok(None);
        };
        if contribution.message_id != reference.message_id {
            return Err(invalid("native selected Context is out of order"));
        }
        let stored;
        let message = if let Some(message) = context
            .get(offset)
            .filter(|m| m.id() == &reference.message_id)
        {
            message
        } else {
            stored = super::canonical::ledger::load_message(connection, &reference.message_id)?;
            &stored
        };
        if reference.conversation_id != *scope
            || !reference.matches(message)
            || !matches!(message,rustx_transcript::message::types::MessageBlock::User(user) if matches!(user.kind,rustx_transcript::message::types::InboundKind::Context(_)))
        {
            return Err(invalid("native selected Context integrity"));
        }
    }
    Ok(Some(frozen.clone()))
}

/// Validate selection without repeating any dynamic semantic transformation.
/// The frozen bodies remain Agent-owned; this checks their immutable history origins and order.
#[allow(clippy::too_many_lines)]
pub(super) fn validate_request_selection(
    connection: &Connection,
    scope: &ConversationId,
    snapshot: &crate::model::snapshot::RequestSnapshot,
) -> Result<Option<FrozenHistory>, StoreError> {
    use rustx_model::input::ModelInputMessage;
    use rustx_model::projected::FrozenModelInput;
    #[cfg(any(test, feature = "test-hooks"))]
    let _stage = crate::sqlite::query_work::time_stage("full_validation");
    let (history, mut frozen) = history_at(connection, scope, &snapshot.history_cut)?;
    let historical_len = history.messages.len();
    let mut expected = history.messages.clone();
    let mut inserted_at = None;
    for contribution in &snapshot.contributions {
        let id = &contribution.message_id;
        if expected.canonical_position(id).is_some() {
            continue;
        }
        let message = super::canonical::ledger::load_message(connection, id)?;
        if !matches!(&message,rustx_transcript::message::types::MessageBlock::User(user) if matches!(user.kind,rustx_transcript::message::types::InboundKind::Context(_)))
        {
            return Err(invalid(
                "core request Context is not a canonical Context fact",
            ));
        }
        expected.push(ModelInputMessage::Canonical(message));
    }
    if let Some(carryover) = &snapshot.unresolved_output_carryover {
        let at = match &snapshot.unresolved_output_carryover_anchor {
            Some(rustx_model::input::RequestOnlyInsertionAnchor::BeforeMessage(id)) => expected
                .canonical_position(id)
                .ok_or_else(|| invalid("missing core carryover anchor"))?,
            Some(rustx_model::input::RequestOnlyInsertionAnchor::AfterCanonical) => historical_len,
            None => return Err(invalid("unanchored core carryover")),
        };
        inserted_at = Some(at);
        expected.insert(
            at,
            ModelInputMessage::RequestOnly(
                rustx_model::input::RequestOnlyModelContext::UnresolvedOutputCarryover(
                    carryover.clone(),
                ),
            ),
        );
    }
    if let Some(FrozenModelInput::RequestOnly(
        feedback @ rustx_model::input::RequestOnlyModelContext::RuntimeFeedback { .. },
    )) = snapshot.input.get(expected.len())
    {
        expected.push(ModelInputMessage::RequestOnly(feedback.clone()));
    }
    if snapshot.input.len() != expected.len() {
        return Err(invalid(
            "frozen request selection omits or adds historical/core items",
        ));
    }
    let mut selected = expected.clone();
    for (index, (actual, expected)) in snapshot
        .input
        .iter()
        .zip(expected.try_shared_iter())
        .enumerate()
    {
        let expected = expected.map_err(|e| storage(e.to_string()))?;
        let valid = match (actual, expected.as_ref()) {
            (FrozenModelInput::Original(reference), ModelInputMessage::Canonical(message)) => {
                reference == &rustx_model::projected::CanonicalMessageRef::of(scope, message)
            }
            (FrozenModelInput::Derived(derived), ModelInputMessage::Canonical(message)) => {
                derived.sources.single()
                    == Some(&rustx_model::projected::CanonicalMessageRef::of(
                        scope, message,
                    ))
                    && derived.checkpoint_sources.is_empty()
                    && rustx_model::transformations::valid(
                        &rustx_model::projected::ProjectedMessage::from(message),
                        &derived.message,
                        &[],
                        &derived.transformations,
                    )
            }
            (FrozenModelInput::Derived(derived), ModelInputMessage::Derived(expected)) => {
                derived.sources == expected.sources
                    && derived.checkpoint_sources == expected.checkpoint_sources
                    && rustx_model::transformations::valid(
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
        if let FrozenModelInput::Derived(derived) = actual {
            selected.replace(index, ModelInputMessage::Derived(derived.as_ref().clone()));
        }
    }
    if !history.tool_associations.is_empty()
        || !snapshot.tool_associations.is_empty()
        || selected.has_tool_relationships()
    {
        let request = snapshot
            .verify_resolved(selected)
            .map_err(|error| invalid(error.to_string()))?;
        let associations = crate::model::occurrence::freeze_associations(
            &history,
            &snapshot.request_id,
            &request,
            inserted_at,
        )
        .map_err(invalid)?;
        if associations != snapshot.tool_associations {
            return Err(invalid(
                "request Tool association does not match the selected canonical occurrence",
            ));
        }
    }
    if super::request::input::exact_prefix(&snapshot.input, &history.input_manifest)? {
        frozen.extend(&history.input_manifest)?;
        Ok(Some(frozen))
    } else {
        Ok(None)
    }
}

/// Original completion or inherited installation selects the actual native head.
pub fn observation_head_id(
    connection: &Connection,
    through: u64,
    lineage: bool,
) -> Result<Option<u64>, StoreError> {
    let inherited = if lineage {
        inherited_count(connection)?
    } else {
        0
    };
    Ok(frontier_at(connection, through, inherited)?.map(|p| p.header.id))
}

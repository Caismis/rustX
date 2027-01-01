//! State observation from the native Goal, Todo and Compaction records.
use super::{Connection, OptionalExtension, StoreError, decode, params, storage};
use crate::observation::{
    ObservationReadCut, ObservationValueChunk, RequestObservationField, RequestObservationPage,
};
use crate::sqlite::observation_event::inline::Source;
use crate::sqlite::statements::FixedStatements;
use rustx_events::context::operation::{
    CompactionMode, CompactionOperationStatus, ViewCompactionProgress,
};
use rustx_events::goal_lifecycle::GoalView;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::CompactionOperationId;
use rustx_transcript::goal::GoalSnapshot;
use rustx_transcript::message::types::MessageBlock;

const FOREGROUND_KINDS: [&str; 6] = [
    "compaction_started",
    "compaction_chunk_accepted",
    "compaction_skipped",
    "compaction_cancelled",
    "compaction_failed",
    "compaction_completed",
];
const STATUS_KIND: &str = "compaction_operation_updated";

fn goal_at(
    connection: &Connection,
    cut: &ObservationReadCut,
) -> Result<Option<GoalSnapshot>, StoreError> {
    crate::records::documents::read_positioned_document(
        connection,
        cut.read.conversation_id.as_str(),
        super::inbox::GOAL_KIND,
        "",
        cut.read.journal,
    )?
    .map(|content| decode(&content, "Goal"))
    .transpose()
}

fn todo_position(
    connection: &Connection,
    first: u64,
    last: u64,
) -> Result<Option<u64>, StoreError> {
    connection
        .query_row_cached(
            "SELECT message_ordinal FROM entries INDEXED BY entries_todo_publication_idx
         WHERE conversation_id=rustx_conversation_row() AND todo_publication=1 AND message_ordinal BETWEEN ?1 AND ?2 ORDER BY message_ordinal DESC LIMIT 1",
            params![first, last],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage(error.to_string()))
}

fn todo_message(connection: &Connection, position: u64) -> Result<MessageBlock, StoreError> {
    let json: String = connection
        .query_row_cached(
            "SELECT resolved_message_json FROM canonical_messages WHERE message_ordinal=?1 AND todo_publication=1",
            [position],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage(error.to_string()))?
        .ok_or_else(unavailable)?;
    decode(&json, "canonical Todo message")
}

pub fn todo_head(
    connection: &Connection,
    first: u64,
    last: u64,
) -> Result<Option<crate::NativeTodoObservation>, StoreError> {
    let Some(position) = todo_position(connection, first, last)? else {
        return Ok(None);
    };
    let message = todo_message(connection, position)?;
    todo_summary(todo_value(&message).ok_or_else(unavailable)?, position).map(Some)
}

fn unavailable() -> StoreError {
    StoreError::InvalidReference("native state source unavailable at read cut".into())
}

fn latest_compaction(
    connection: &Connection,
    through: u64,
    foreground: bool,
) -> Result<Option<u64>, StoreError> {
    let through = super::seq_to_i64(through)?;
    let mut statement = connection.prepare_cached(concat!(
        "SELECT wire_sequence FROM entries AS event INDEXED BY entries_journal_kind_idx WHERE event.conversation_id=rustx_conversation_row() AND ",
        "event_kind_key", "=?1 AND wire_sequence<=?2 AND (?3=0 OR NOT EXISTS (
            SELECT 1 FROM entries AS start INDEXED BY entries_journal_compaction_operation_kind_idx
            WHERE start.conversation_id=rustx_conversation_row() AND start.event_operation_id=event.event_operation_id AND start.event_kind='compaction_started'
              AND start.wire_sequence<=event.wire_sequence AND json_extract(start.event_json,'$.event.mode')='proactive'
        )) ORDER BY wire_sequence DESC LIMIT 1",
    )).map_err(|error| storage(error.to_string()))?;
    let mut latest = None;
    for kind in FOREGROUND_KINDS
        .into_iter()
        .chain((!foreground).then_some(STATUS_KIND))
    {
        let sequence: Option<u64> = statement
            .query_row(params![kind, through, foreground], |row| row.get(0))
            .optional()
            .map_err(|error| storage(error.to_string()))?;
        latest = latest.max(sequence);
    }
    Ok(latest)
}

pub(super) fn latest_foreground_compaction(
    connection: &Connection,
    through: u64,
) -> Result<Option<u64>, StoreError> {
    latest_compaction(connection, through, true)
}

pub(super) fn compaction_event(
    connection: &Connection,
    sequence: u64,
) -> Result<RuntimeEventEnvelope, StoreError> {
    let json: String = connection
        .query_row_cached(
            "SELECT event_json FROM conversation_entries WHERE wire_sequence=?1",
            [sequence],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage(error.to_string()))?
        .ok_or_else(unavailable)?;
    decode(&json, "Compaction event")
}

pub(super) fn has_compaction_status(
    connection: &Connection,
    operation: &CompactionOperationId,
) -> Result<bool, StoreError> {
    connection
        .query_row_cached(
            "SELECT EXISTS(SELECT 1 FROM entries INDEXED BY entries_journal_compaction_operation_kind_idx
         WHERE conversation_id=rustx_conversation_row() AND event_operation_id=?1 AND event_kind='compaction_operation_updated')",
            [operation.as_str()],
            |row| row.get(0),
        )
        .map_err(|error| storage(error.to_string()))
}

pub(super) fn latest_compaction_operations(
    connection: &Connection,
    through: u64,
) -> Result<Vec<CompactionOperationStatus>, StoreError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT json_extract(event_json,'$.event.status') FROM conversation_entries WHERE wire_sequence IN (
         SELECT MAX(wire_sequence) FROM entries INDEXED BY entries_journal_compaction_generation_idx
         WHERE conversation_id=rustx_conversation_row() AND event_kind='compaction_operation_updated' AND wire_sequence<=?1
         GROUP BY json_extract(event_json,'$.event.status.admission_generation')
         ORDER BY json_extract(event_json,'$.event.status.admission_generation') DESC LIMIT 2)
         ORDER BY json_extract(event_json,'$.event.status.admission_generation')",
        )
        .map_err(|error| storage(error.to_string()))?;
    let statuses = statement
        .query_map([super::seq_to_i64(through)?], |row| row.get::<_, String>(0))
        .map_err(|error| storage(error.to_string()))?;
    statuses
        .map(|row| {
            let status: CompactionOperationStatus = decode(
                &row.map_err(|error| storage(error.to_string()))?,
                "Compaction operation",
            )?;
            status.validate().map_err(storage)?;
            Ok(status)
        })
        .collect()
}

pub fn source(
    connection: &Connection,
    domain: &str,
    cut: &ObservationReadCut,
) -> Result<Option<String>, StoreError> {
    Ok(match domain {
        "goal" => goal_at(connection, cut)?.map(|goal| goal_id(&goal)),
        "todos" => todo_position(connection, 1, cut.ledger_through)?
            .map(|position| format!("todos/{position}")),
        "context" => latest_compaction(connection, cut.read.journal, false)?
            .map(|sequence| format!("context/{sequence}")),
        _ => return Err(unavailable()),
    })
}

fn goal_id(goal: &GoalSnapshot) -> String {
    format!("goal/{}/{}", goal.reference.id, goal.reference.revision)
}

fn positioned_id(id: &str, domain: &str, through: u64) -> Result<u64, StoreError> {
    let position = id
        .strip_prefix(domain)
        .and_then(|tail| tail.strip_prefix('/'))
        .and_then(|part| part.parse::<u64>().ok())
        .filter(|position| *position <= through)
        .ok_or_else(unavailable)?;
    if id != format!("{domain}/{position}") {
        return Err(unavailable());
    }
    Ok(position)
}

fn layout(value: &(impl serde::Serialize + schemars::JsonSchema)) -> Result<Source, StoreError> {
    Source::new(crate::read_layout::SeekableObservationSource::new(value).map_err(storage)?)
}

fn context_layout(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
) -> Result<Source, StoreError> {
    let value = match &event.event {
        RuntimeEvent::CompactionStarted { operation_id, mode }
            if *mode != CompactionMode::Proactive =>
        {
            serde_json::json!({"compaction_progress": ViewCompactionProgress {
                operation_id: operation_id.clone(), mode: *mode, accepted_fragments: 0, source_manifest: None, generation: None,
            }})
        }
        RuntimeEvent::CompactionStarted { .. } => serde_json::json!({}),
        RuntimeEvent::CompactionOperationUpdated { status } => {
            serde_json::json!({"compaction_operation": status})
        }
        RuntimeEvent::CompactionChunkAccepted {
            operation_id,
            accepted_fragments,
            source_manifest,
            generation,
        } => {
            let mode = compaction_start_mode(connection, operation_id, event.sequence)?;
            if mode == CompactionMode::Proactive {
                serde_json::json!({})
            } else {
                serde_json::json!({"compaction_progress": ViewCompactionProgress {
                    operation_id: operation_id.clone(), mode, accepted_fragments: *accepted_fragments,
                    source_manifest: Some(source_manifest.clone()), generation: generation.clone(),
                }})
            }
        }
        RuntimeEvent::CompactionSkipped { .. } | RuntimeEvent::CompactionCancelled { .. } => {
            serde_json::json!({"compaction_progress": null})
        }
        RuntimeEvent::CompactionFailed { error, .. } => {
            serde_json::json!({"compaction_error": error, "compaction_progress": null})
        }
        RuntimeEvent::CompactionCompleted { occupancy, .. } => {
            #[derive(serde::Serialize, schemars::JsonSchema)]
            struct Completion<'a> {
                latest_compaction: crate::observation::head::ViewCompaction,
                occupancy: &'a Option<rustx_transcript::context::occupancy::ContextOccupancy>,
                compaction_progress: Option<ViewCompactionProgress>,
            }
            return layout(&Completion {
                latest_compaction: super::observation_occupancy::compaction(connection, event)?,
                occupancy,
                compaction_progress: None,
            });
        }
        _ => return Err(unavailable()),
    };
    layout(&value)
}

fn load(
    connection: &Connection,
    domain: &str,
    id: &str,
    cut: &ObservationReadCut,
) -> Result<Source, StoreError> {
    if id.len() > 512 {
        return Err(unavailable());
    }
    match domain {
        "goal" => {
            let goal = goal_at(connection, cut)?
                .filter(|goal| goal_id(goal) == id)
                .ok_or_else(unavailable)?;
            layout(&GoalView {
                current: Some(goal),
            })
        }
        "todos" => {
            let message = todo_message(connection, positioned_id(id, domain, cut.ledger_through)?)?;
            layout(todo_value(&message).ok_or_else(unavailable)?)
        }
        "context" => context_layout(
            connection,
            &compaction_event(connection, positioned_id(id, domain, cut.read.journal)?)?,
        ),
        _ => Err(unavailable()),
    }
}

pub fn header(
    connection: &Connection,
    domain: &str,
    id: &str,
    cut: &ObservationReadCut,
    path: &[String],
) -> Result<RequestObservationField, StoreError> {
    let (start, end, children_total, bytes) = load(connection, domain, id, cut)?.field(path)?;
    Ok(RequestObservationField {
        path: path.to_vec(),
        key: None,
        value: serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string()))?,
        content: Vec::new(),
        collections: Vec::new(),
        encoded_bytes: end - start,
        children_total,
        deferred: end - start > bytes.len() as u64,
    })
}

pub fn page(
    connection: &Connection,
    domain: &str,
    id: &str,
    cut: &ObservationReadCut,
    path: &[String],
    offset: u64,
    limit: usize,
) -> Result<RequestObservationPage, StoreError> {
    load(connection, domain, id, cut)?.page(path, offset, limit)
}

pub fn read(
    connection: &Connection,
    domain: &str,
    id: &str,
    cut: &ObservationReadCut,
    path: &[String],
    offset: u64,
    max_bytes: u32,
) -> Result<ObservationValueChunk, StoreError> {
    load(connection, domain, id, cut)?.read(path, offset, max_bytes)
}

pub(super) fn occupancy_model(
    connection: &Connection,
    sequence: Option<u64>,
    through: u64,
    offset: u64,
    max_bytes: u32,
) -> Result<ObservationValueChunk, StoreError> {
    let occupancy = if let Some(sequence) = sequence {
        if sequence == 0 || sequence > through {
            return Err(StoreError::InvalidContentRange);
        }
        let RuntimeEvent::CompactionCompleted { occupancy, .. } =
            compaction_event(connection, sequence)?.event
        else {
            return Err(unavailable());
        };
        occupancy
    } else {
        super::canonical::read_lineage_occupancy(connection)?
    }
    .ok_or_else(unavailable)?;
    layout(&occupancy)?.read(&["model".into()], offset, max_bytes)
}

#[must_use]
pub fn todo_value(
    message: &rustx_transcript::message::types::MessageBlock,
) -> Option<&rustx_transcript::tools::todo::TodoSnapshot> {
    let rustx_transcript::message::types::MessageBlock::Tool(tool) = message else {
        return None;
    };
    Some(&tool.result.todo_effects.last()?.snapshot)
}

pub(super) fn todo_summary(
    value: &rustx_transcript::tools::todo::TodoSnapshot,
    ledger: u64,
) -> Result<crate::NativeTodoObservation, StoreError> {
    value
        .validate()
        .map_err(|error| storage(error.to_string()))?;
    let mut snapshot = rustx_transcript::tools::todo::TodoSnapshot {
        todos: Vec::new(),
        counts: value.counts,
    };
    let mut remaining = 15_360;
    for task in value.todos.iter().take(32) {
        let Some(bytes) = rustx_observation::bounded::bounded_bytes(task, remaining) else {
            break;
        };
        remaining = remaining.saturating_sub(bytes.len() + 1);
        snapshot.todos.push(task.clone());
    }
    let total = value.todos.len() as u64;
    let loaded = snapshot.todos.len() as u64;
    Ok(crate::NativeTodoObservation {
        source_ledger_position: ledger,
        snapshot,
        total,
        loaded,
        next_offset: (loaded < total).then_some(loaded),
    })
}
pub(super) fn compaction_start_mode(
    connection: &Connection,
    operation_id: &rustx_identity::CompactionOperationId,
    before: u64,
) -> Result<rustx_events::context::operation::CompactionMode, StoreError> {
    let value: Option<Option<String>> = connection
        .query_row(
            "SELECT CASE WHEN length(CAST(json_extract(event_json,'$.event.mode') AS BLOB))<=16 THEN json_extract(event_json,'$.event.mode') END FROM entries INDEXED BY entries_journal_compaction_operation_kind_idx WHERE conversation_id=rustx_conversation_row() AND event_operation_id=?1 AND event_kind='compaction_started' AND wire_sequence<?2 ORDER BY wire_sequence ASC LIMIT 1",
            params![operation_id.as_str(), before],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage(error.to_string()))?;
    let mode = value
        .flatten()
        .ok_or_else(|| StoreError::InvalidReference("compaction start mode unavailable".into()))?;
    serde_json::from_value(serde_json::Value::String(mode))
        .map_err(|_| StoreError::InvalidReference("invalid compaction start mode".into()))
}

//! Finite native reading evidence; original model fields keep their immutable source.
use super::{Connection, OptionalExtension, StoreError};
use crate::observation::occupancy::ViewContextOccupancy;
use crate::sqlite::statements::FixedStatements;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static FAIL_COMPACTION_CAPTURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
#[cfg(any(test, feature = "test-hooks"))]
pub struct CompactionCaptureFault;
#[cfg(any(test, feature = "test-hooks"))]
impl Drop for CompactionCaptureFault {
    fn drop(&mut self) {
        FAIL_COMPACTION_CAPTURE.with(|fault| fault.set(false));
    }
}
#[cfg(any(test, feature = "test-hooks"))]
#[must_use]
pub fn compaction_capture_fault() -> CompactionCaptureFault {
    FAIL_COMPACTION_CAPTURE.with(|fault| assert!(!fault.replace(true)));
    CompactionCaptureFault
}

pub fn witness(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
) -> Result<Option<crate::observation::OccupancyObservation>, StoreError> {
    Ok(match &event.event {
        RuntimeEvent::CompactionCompleted { occupancy, .. } => {
            let Ok(compaction) = compaction(connection, event) else {
                return Ok(None);
            };
            let projection_head = super::optional_display_value(
                super::observation_projection::read(connection, event.sequence),
            )?
            .flatten();
            let Some(projection_head) = projection_head else {
                return Ok(None);
            };
            if projection_head.activation_id != compaction.activation_id
                || projection_head.checkpoint_id != compaction.checkpoint_id
                || projection_head.origin.completed_journal.0 != event.sequence
            {
                return Ok(None);
            }
            Some(crate::observation::OccupancyObservation {
                projection_head,
                compaction,
                value: occupancy.as_ref().map(|value| {
                    ViewContextOccupancy::from_native(
                        value,
                        Some(format!("context.occupancy.{}.model", event.sequence)),
                    )
                }),
            })
        }
        _ => None,
    })
}

pub fn compaction(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
) -> Result<crate::observation::head::ViewCompaction, StoreError> {
    let RuntimeEvent::CompactionCompleted {
        operation_id,
        generation,
        checkpoint_id,
        activation_id,
        tokens_before,
        estimated_tokens_after,
        ..
    } = &event.event
    else {
        return Err(StoreError::InvalidReference(
            "native event is not a completed compaction".into(),
        ));
    };
    #[cfg(any(test, feature = "test-hooks"))]
    if FAIL_COMPACTION_CAPTURE.with(std::cell::Cell::get) {
        return Err(super::storage(
            "fault injected at derived compaction capture",
        ));
    }
    let _ = connection;
    Ok(crate::observation::head::ViewCompaction {
        operation_id: operation_id.clone(),
        generation: *generation,
        checkpoint_id: checkpoint_id.clone(),
        activation_id: *activation_id,
        tokens_before: *tokens_before,
        estimated_tokens_after: *estimated_tokens_after,
    })
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static READ_WORK:std::cell::Cell<(usize,usize)>=const{std::cell::Cell::new((0,0))}; }
#[cfg(any(test, feature = "test-hooks"))]
pub fn read_work() -> (usize, usize) {
    READ_WORK.with(std::cell::Cell::get)
}

fn reading(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
) -> Result<Option<ViewContextOccupancy>, StoreError> {
    Ok(match &event.event {
        RuntimeEvent::ModelRequestCompleted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent { .. },
            request_id,
            usage: Some(usage),
            ..
        }
        | RuntimeEvent::ModelRequestFailed {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent { .. },
            request_id,
            usage: Some(usage),
            ..
        } if usage.input_tokens.is_some() => super::observation_request_summary::occupancy(
            connection,
            request_id,
            usage,
            event.sequence,
        )?,
        RuntimeEvent::CompactionCompleted { occupancy, .. } => occupancy.as_ref().map(|value| {
            ViewContextOccupancy::from_native(
                value,
                Some(format!("context.occupancy.{}.model", event.sequence)),
            )
        }),
        _ => None,
    })
}

macro_rules! context_reading {
    () => {
        concat!(
            "(event_kind_key='compaction_completed' OR
        (event_kind_key BETWEEN ",
            journal_key!(model_request_completed),
            " AND ",
            journal_key!(model_request_failed),
            " AND event_owner_kind='agent'
         AND coalesce(json_type(event_json,'$.event.usage.input_tokens'),'null')!='null'))"
        )
    };
}
pub(super) const PREDICATE: &str = context_reading!();
pub(super) const INDEX: &str = concat!(
    "CREATE INDEX IF NOT EXISTS entries_journal_context_reading_idx ON entries(conversation_id,wire_sequence) WHERE ",
    context_reading!()
);
const LATEST: &str = concat!(
    "SELECT wire_sequence,event_json FROM entries INDEXED BY entries_journal_context_reading_idx
     WHERE conversation_id=rustx_conversation_row() AND wire_sequence<=?1 AND ",
    context_reading!(),
    " ORDER BY wire_sequence DESC LIMIT 1"
);

pub fn read(
    connection: &Connection,
    through: u64,
) -> Result<Option<ViewContextOccupancy>, StoreError> {
    at(connection, through, true)
}

pub(super) fn at(
    connection: &Connection,
    through: u64,
    lineage: bool,
) -> Result<Option<ViewContextOccupancy>, StoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    READ_WORK.with(|work| work.set((0, 0)));
    let selected = connection
        .query_row_cached(LATEST, [through], |row| {
            Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?))
        })
        .optional()
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    let value = if let Some((sequence, json)) = selected {
        let event: RuntimeEventEnvelope = super::decode(&json, "event sequence")?;
        if !matches!(event.event, RuntimeEvent::CompactionCompleted { .. }) {
            let valid: bool = connection.query_row_cached(
                "SELECT EXISTS(SELECT 1 FROM conversation_entries e
                    JOIN documents d ON d.scope=e.conversation_id AND d.kind='request' AND d.key=e.event_request_id
                    JOIN conversation_entries started ON started.conversation_id=d.scope AND started.position=d.position
                    WHERE e.wire_sequence=?1 AND started.wire_sequence<e.wire_sequence
                      AND started.event_kind='model_request_started' AND started.event_owner_kind='agent'
                      AND started.event_request_id=d.key AND started.attempt_id=e.attempt_id AND started.turn_id=e.turn_id
                      AND started.event_json->'$.event.owner.identity'=e.event_json->'$.event.owner.identity')",
                [sequence], |row| row.get(0),
            ).map_err(|error| super::sqlite_error(&error, error.to_string()))?;
            if !valid {
                return Err(StoreError::InvalidReference(
                    "primary occupancy fact has missing or inconsistent mandatory ownership".into(),
                ));
            }
        }
        reading(connection, &event)?
    } else if !lineage {
        None
    } else {
        super::canonical::read_lineage_occupancy(connection)?
            .as_ref()
            .map(|value| {
                ViewContextOccupancy::from_native(
                    value,
                    Some("context.occupancy.inherited.model".into()),
                )
            })
    };
    #[cfg(any(test, feature = "test-hooks"))]
    if let Some(value) = &value {
        READ_WORK
            .with(|work| work.set((1, serde_json::to_vec(value).map_or(0, |bytes| bytes.len()))));
    }
    Ok(value)
}

pub fn model_read(
    connection: &Connection,
    sequence: Option<u64>,
    through: u64,
    offset: u64,
    max_bytes: u32,
) -> Result<crate::observation::ObservationValueChunk, StoreError> {
    super::observation_state::occupancy_model(connection, sequence, through, offset, max_bytes)
}

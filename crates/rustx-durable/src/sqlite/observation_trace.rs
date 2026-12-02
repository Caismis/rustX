//! Bounded typed read evidence over the existing original J/C/request rows.
use super::{Connection, ConversationStoreError, OptionalExtension, params, storage};
use crate::observation::trace::{TraceFieldKind, TraceFieldSource};
use crate::observation::{
    HEADER_ENCODED_MAX, ObservationReadCut, RequestReadSummary, TraceAdoptionClass,
    TraceBootstrapFact, TraceCanonicalSummary, TraceFactData, TraceFactHeader, TraceFactKind,
    TraceFactQuery, TraceFactScope, TraceRequestContextPage, TraceRequestPredecessorHeader,
    TraceTerminalClass, TraceTerminalHeader, TraceToolProposalSummary,
};
use crate::sqlite::statements::FixedStatements;
mod canonical;
mod catalog;
#[cfg(test)]
mod catalog_tests;
mod event;
mod inspection;
mod request;
pub(super) use request::previous_primary;
mod storage;
pub use canonical::{index_canonical, index_proposals};
pub use catalog::{
    INVALIDATIONS as CATALOG_INVALIDATIONS, create_schema as create_catalog_schema, index_catalog,
};
pub use event::settle_fields;
pub use event::{
    Prepared, index_event, prepare_event, prepare_request_core, request_core, tool_request_owner,
};
#[cfg(any(test, feature = "test-hooks"))]
pub use event::{accepted_compare_work, accepted_identity_equal};
pub use inspection::{adoption_page, capture_definitions, tool_definition};
pub use request::{context, index_context, predecessor, retry_failure};

/// Count and seek at most 1,025 operation-owned source rows. Native
/// compaction admits at most 256 planned starts and 12 recovery starts.
pub(super) fn compaction_call_ids(
    connection: &Connection,
    cut: &ObservationReadCut,
    operation: &rustx_types::runtime::identity::CompactionOperationId,
    after: Option<u64>,
    limit: usize,
) -> Result<crate::observation::TraceCompactionCallIds, ConversationStoreError> {
    const PREDICATE: &str = "json_extract(event_json,'$.event.business_source.operation_id')=?1 AND event_kind='auxiliary_call_started'";
    if limit == 0 || limit > 32 || after.is_some_and(|value| value == 0 || value > cut.read.journal)
    {
        return Err(ConversationStoreError::InvalidReference(
            "invalid Compaction Call page".into(),
        ));
    }
    if let Some(after) = after {
        let sql = format!(
            "SELECT EXISTS(SELECT 1 FROM events INDEXED BY events_auxiliary_compaction_kind_idx WHERE {PREDICATE} AND sequence=?2 AND sequence<=?3)"
        );
        let valid: bool = connection
            .query_row(
                &sql,
                params![operation.as_str(), after, cut.read.journal],
                |row| row.get(0),
            )
            .map_err(|error| storage(error.to_string()))?;
        if !valid {
            return Err(ConversationStoreError::InvalidReference(
                "foreign Compaction Call cursor".into(),
            ));
        }
    }
    let sql = format!(
        "SELECT count(*) FROM (SELECT sequence FROM events INDEXED BY events_auxiliary_compaction_kind_idx WHERE {PREDICATE} AND sequence<=?2 LIMIT 1025)"
    );
    let total: u64 = connection
        .query_row(&sql, params![operation.as_str(), cut.read.journal], |row| {
            row.get(0)
        })
        .map_err(|error| storage(error.to_string()))?;
    if total > 1024 {
        return Err(ConversationStoreError::ObservationCapacityExceeded);
    }
    let sql = format!(
        "SELECT sequence, json_extract(event_json,'$.event.call_id') FROM events INDEXED BY events_auxiliary_compaction_kind_idx WHERE {PREDICATE} AND sequence>?2 AND sequence<=?3 ORDER BY sequence LIMIT ?4"
    );
    let mut statement = connection
        .prepare_cached(&sql)
        .map_err(|error| storage(error.to_string()))?;
    let rows = statement
        .query_map(
            params![
                operation.as_str(),
                after.unwrap_or(0),
                cut.read.journal,
                i64::try_from(limit + 1).expect("bounded page limit")
            ],
            |row| Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?)),
        )
        .map_err(|error| storage(error.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| storage(error.to_string()))?;
    let more = rows.len() > limit;
    let items: Vec<_> = rows
        .into_iter()
        .take(limit)
        .map(|(sequence, id)| {
            (
                sequence,
                rustx_types::runtime::identity::AuxiliaryCallId::new(id),
            )
        })
        .collect();
    let next_offset = more.then(|| items.last().expect("positive page limit").0);
    Ok(crate::observation::TraceCompactionCallIds {
        total,
        items,
        next_offset,
    })
}

impl TraceFactKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AttemptStarted => "attempt_started",
            Self::AttemptCompleted => "attempt_completed",
            Self::AttemptFailed => "attempt_failed",
            Self::AttemptCancelled => "attempt_cancelled",
            Self::AttemptTimedOut => "attempt_timed_out",
            Self::AttemptLimitExceeded => "attempt_limit_exceeded",
            Self::TurnStarted => "turn_started",
            Self::TurnCompleted => "turn_completed",
            Self::InboundTurnAdopted => "inbound_turn_adopted",
            Self::ModelRequestStarted => "model_request_started",
            Self::ModelRequestCompleted => "model_request_completed",
            Self::ModelRequestFailed => "model_request_failed",
            Self::AssistantMessageCommitted => "assistant_message_committed",
            Self::ToolExecutionStarted => "tool_execution_started",
            Self::ToolCallRequested => "tool_call_requested",
            Self::ToolExecutionCompleted => "tool_execution_completed",
            Self::ToolExecutionFailed => "tool_execution_failed",
            Self::ToolMessageCommitted => "tool_message_committed",
            Self::CompactionStarted => "compaction_started",
            Self::CompactionOperationUpdated => "compaction_operation_updated",
            Self::CompactionCompleted => "compaction_completed",
            Self::CompactionFailed => "compaction_failed",
            Self::CompactionCancelled => "compaction_cancelled",
            Self::CompactionSkipped => "compaction_skipped",
            Self::BackgroundExecutionCommitted => "background_execution_committed",
            Self::BackgroundTerminalPublished => "background_terminal_published",
            Self::SubagentOwnershipCommitted => "subagent_ownership_committed",
            Self::SubagentTerminalPublished => "subagent_terminal_published",
            Self::SubagentTerminalSettled => "subagent_terminal_settled",
            Self::WorkflowStarted => "workflow_started",
            Self::WorkflowCompleted => "workflow_completed",
            Self::WorkflowFailed => "workflow_failed",
            Self::WorkflowCancelled => "workflow_cancelled",
            Self::InteractionRequested => "interaction_requested",
            Self::InteractionSettled => "interaction_settled",
            Self::HookRunStarted => "hook_run_started",
            Self::HookRunSettled => "hook_run_settled",
            Self::ConfigurationApplied => "configuration_applied",
        }
    }
    /// Every native Trace fact kind.
    pub const ALL: [Self; 38] = [
        Self::AttemptStarted,
        Self::AttemptCompleted,
        Self::AttemptFailed,
        Self::AttemptCancelled,
        Self::AttemptTimedOut,
        Self::AttemptLimitExceeded,
        Self::TurnStarted,
        Self::TurnCompleted,
        Self::InboundTurnAdopted,
        Self::ModelRequestStarted,
        Self::ModelRequestCompleted,
        Self::ModelRequestFailed,
        Self::AssistantMessageCommitted,
        Self::ToolExecutionStarted,
        Self::ToolExecutionCompleted,
        Self::ToolExecutionFailed,
        Self::ToolMessageCommitted,
        Self::CompactionStarted,
        Self::CompactionOperationUpdated,
        Self::CompactionCompleted,
        Self::CompactionFailed,
        Self::CompactionCancelled,
        Self::CompactionSkipped,
        Self::BackgroundExecutionCommitted,
        Self::BackgroundTerminalPublished,
        Self::SubagentOwnershipCommitted,
        Self::SubagentTerminalPublished,
        Self::SubagentTerminalSettled,
        Self::WorkflowStarted,
        Self::WorkflowCompleted,
        Self::WorkflowFailed,
        Self::WorkflowCancelled,
        Self::InteractionRequested,
        Self::InteractionSettled,
        Self::HookRunStarted,
        Self::HookRunSettled,
        Self::ConfigurationApplied,
        Self::ToolCallRequested,
    ];
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }
    /// The kinds that open a Trace record: the one classification every
    /// Trace query and count uses.
    #[must_use]
    pub fn anchors() -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|kind| kind.is_anchor())
            .collect()
    }
    #[must_use]
    pub const fn is_anchor(self) -> bool {
        matches!(
            self,
            Self::AttemptStarted
                | Self::TurnStarted
                | Self::InboundTurnAdopted
                | Self::ModelRequestStarted
                | Self::AssistantMessageCommitted
                | Self::ToolExecutionStarted
                | Self::ToolCallRequested
                | Self::CompactionStarted
                | Self::BackgroundExecutionCommitted
                | Self::SubagentOwnershipCommitted
                | Self::WorkflowStarted
                | Self::InteractionRequested
                | Self::HookRunStarted
                | Self::HookRunSettled
                | Self::ConfigurationApplied
        )
    }
}
#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static READ_WORK:std::cell::Cell<(usize,usize)>=const {std::cell::Cell::new((0,0))}; }
#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static HEADER_QUERIES:std::cell::Cell<usize>=const {std::cell::Cell::new(0)}; }
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_header_queries() -> usize {
    HEADER_QUERIES.with(|count| count.replace(0))
}
#[cfg(any(test, feature = "test-hooks"))]
pub fn read_work() -> (usize, usize) {
    READ_WORK.with(|work| work.replace((0, 0)))
}
fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, ConversationStoreError> {
    if bytes.len() > HEADER_ENCODED_MAX {
        return Err(storage("native Trace header exceeds bound"));
    }
    #[cfg(any(test, feature = "test-hooks"))]
    READ_WORK.with(|work| {
        let (rows, total) = work.get();
        work.set((rows + 1, total + bytes.len()));
    });
    serde_json::from_slice(bytes).map_err(|_| storage("native Trace header corrupt"))
}
fn encode(value: &impl serde::Serialize) -> Result<Vec<u8>, ConversationStoreError> {
    rustx_types::observation::bounded::bounded_bytes(value, HEADER_ENCODED_MAX)
        .ok_or_else(|| storage("native Trace header exceeds bound"))
}
pub fn encode_fact(value: &TraceFactHeader) -> Result<Vec<u8>, ConversationStoreError> {
    storage::encode(value)
}
pub fn decode_fact(bytes: &[u8]) -> Result<TraceFactHeader, ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    READ_WORK.with(|work| {
        let (rows, total) = work.get();
        work.set((rows + 1, total + bytes.len()));
    });
    storage::decode(bytes)
}
type HeaderRow = (
    Option<Vec<u8>>,
    Option<String>,
    String,
    Option<u64>,
    Option<String>,
);

fn header_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<HeaderRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
    ))
}

fn decode_header(row: HeaderRow, sequence: u64) -> Result<TraceFactHeader, ConversationStoreError> {
    let (bytes, kind, time, owner, source_owner) = row;
    let source_owner = source_owner
        .map(|value| {
            serde_json::from_value::<crate::observation::RequestOwnerKind>(
                serde_json::Value::String(value),
            )
            .map_err(|_| storage("original request owner is corrupt"))
        })
        .transpose()?;
    let header =
        decode_fact(&bytes.ok_or_else(|| storage("native Trace fact header unavailable"))?)?;
    if header.sequence != sequence
        || Some(header.kind.as_str()) != kind.as_deref()
        || header.timestamp.to_rfc3339() != time
        || header.owner_anchor != owner
        || header.owner != source_owner
    {
        return Err(storage(
            "native Trace fact header disagrees with original J",
        ));
    }
    Ok(header)
}

pub fn header(
    connection: &Connection,
    sequence: u64,
    through: u64,
) -> Result<TraceFactHeader, ConversationStoreError> {
    if sequence == 0 || sequence > through {
        return Err(ConversationStoreError::InvalidReference(
            "Trace source beyond original J cut".into(),
        ));
    }
    #[cfg(any(test, feature = "test-hooks"))]
    HEADER_QUERIES.with(|count| count.set(count.get() + 1));
    let row = connection.prepare_cached("SELECT observation_trace_fact,observation_kind,event_timestamp,observation_trace_owner,(SELECT owner_kind FROM request_owners WHERE start_sequence=e.sequence OR terminal_sequence=e.sequence) FROM events e WHERE sequence=?1").map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?.query_row(
        [sequence],header_row).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    decode_header(
        row.ok_or_else(|| {
            ConversationStoreError::InvalidReference("original Trace J absent".into())
        })?,
        sequence,
    )
}

/// Candidate seeks and truncation have already fixed at most 32 rows. Only
/// these rows' independent headers are fetched, in the same validation order
/// as individual `header()` calls; unrelated damaged bodies are never read.
fn headers(
    connection: &Connection,
    sequences: &[u64],
    ascending: bool,
) -> Result<Vec<TraceFactHeader>, ConversationStoreError> {
    if sequences.is_empty() {
        return Ok(Vec::new());
    }
    let sql = if ascending {
        "SELECT observation_trace_fact,observation_kind,event_timestamp,observation_trace_owner,(SELECT owner_kind FROM request_owners WHERE start_sequence=e.sequence OR terminal_sequence=e.sequence),sequence FROM events e WHERE sequence IN(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31,?32) ORDER BY sequence ASC"
    } else {
        "SELECT observation_trace_fact,observation_kind,event_timestamp,observation_trace_owner,(SELECT owner_kind FROM request_owners WHERE start_sequence=e.sequence OR terminal_sequence=e.sequence),sequence FROM events e WHERE sequence IN(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31,?32) ORDER BY sequence DESC"
    };
    let keys: [Option<u64>; 32] = std::array::from_fn(|index| sequences.get(index).copied());
    #[cfg(any(test, feature = "test-hooks"))]
    HEADER_QUERIES.with(|count| count.set(count.get() + 1));
    let mut statement = connection
        .prepare_cached(sql)
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut rows = statement
        .query(rusqlite::params_from_iter(keys))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut result = Vec::with_capacity(sequences.len());
    for &sequence in sequences {
        let row = rows
            .next()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
            .ok_or_else(|| {
                ConversationStoreError::InvalidReference("original Trace J absent".into())
            })?;
        if row
            .get::<_, u64>(5)
            .map_err(|error| storage(error.to_string()))?
            != sequence
        {
            return Err(ConversationStoreError::InvalidReference(
                "original Trace J absent".into(),
            ));
        }
        result.push(decode_header(
            header_row(row).map_err(|error| storage(error.to_string()))?,
            sequence,
        )?);
    }
    Ok(result)
}
fn hook_filters(
    kind: TraceFactKind,
    query: &TraceFactQuery,
    owned: bool,
) -> (&'static str, &'static str, bool) {
    let distinct_hook = if !owned
        && kind == TraceFactKind::HookRunSettled
        && query.kinds.contains(&TraceFactKind::HookRunStarted)
        && query.kinds.iter().all(|k| k.is_anchor())
    {
        " AND observation_trace_owner=sequence"
    } else {
        ""
    };
    let is_hook = matches!(
        kind,
        TraceFactKind::HookRunStarted | TraceFactKind::HookRunSettled
    );
    let ledger_filter = if is_hook {
        " AND COALESCE(json_extract(event_json,'$.event.run.ledger_position'),0)<=?7"
    } else {
        ""
    };
    (distinct_hook, ledger_filter, is_hook)
}

pub fn facts(
    connection: &Connection,
    cut: &ObservationReadCut,
    query: &TraceFactQuery,
) -> Result<Vec<TraceFactHeader>, ConversationStoreError> {
    if query.limit == 0
        || query.limit > 32
        || query.kinds.is_empty()
        || query.kinds.len() > TraceFactKind::ALL.len()
    {
        return Err(ConversationStoreError::InvalidReference(
            "invalid bounded Trace fact query".into(),
        ));
    }
    let through = cut.read.journal;
    if matches!(query.scope, TraceFactScope::All | TraceFactScope::Agent) {
        let missing:bool=connection.query_row_cached("SELECT EXISTS(SELECT 1 FROM events INDEXED BY events_aggregate_holes_idx WHERE observation_aggregate_holes>0 AND observation_aggregate_holes IN (1,3,5,7) AND sequence>?1 AND sequence<=?2 AND sequence<?3)",params![query.after,through,query.before.unwrap_or(through.saturating_add(1))],|row|row.get(0)).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        if missing {
            return Err(storage("native Trace fact header unavailable"));
        }
    }
    let before = query.before.unwrap_or(through.saturating_add(1));
    let owner = match query.scope {
        TraceFactScope::All | TraceFactScope::Agent => None,
        TraceFactScope::Owner { anchor_sequence } => {
            if !header(connection, anchor_sequence, through)?
                .kind
                .is_anchor()
            {
                return Err(ConversationStoreError::InvalidReference(
                    "Trace owner is not an original anchor".into(),
                ));
            }
            let missing:bool=connection.query_row_cached("SELECT EXISTS(SELECT 1 FROM events INDEXED BY events_aggregate_holes_idx WHERE observation_aggregate_holes>0 AND observation_aggregate_holes IN (1,3,5,7) AND sequence>=?1 AND sequence<=?2)",params![anchor_sequence,through],|row|row.get(0)).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
            if missing {
                return Err(storage("native Trace owner relationship unavailable"));
            }
            Some(anchor_sequence)
        }
    };
    // Required membership is written with the original event before optional
    // Trace capture. It excludes auxiliary facts while retaining primary facts
    // whose header or ownership is missing, so those failures remain visible.
    // Seek only bounded numeric candidates per closed kind, then fetch <=32
    // headers. No original body and no growing multi-kind sort is read.
    let mut sequences = Vec::with_capacity(query.limit * query.kinds.len());
    for kind in &query.kinds {
        if matches!(query.scope, TraceFactScope::Agent)
            && !matches!(
                kind,
                TraceFactKind::ModelRequestStarted
                    | TraceFactKind::ModelRequestCompleted
                    | TraceFactKind::ModelRequestFailed
            )
        {
            continue;
        }
        let (index, predicate) = match query.scope {
            TraceFactScope::Owner { .. } => {
                ("events_trace_owner_idx", "observation_trace_owner=?5")
            }
            TraceFactScope::Agent | TraceFactScope::All => (
                "events_primary_trace_kind_idx",
                "observation_trace_fact_required=1",
            ),
        };
        let (kind_column, kind_value) = if owner.is_some() {
            (
                "observation_kind",
                rusqlite::types::Value::Text(kind.as_str().into()),
            )
        } else {
            (
                super::event_kind_key::OBSERVATION,
                super::event_kind_key::parameter(kind.as_str()),
            )
        };
        let (distinct_hook, ledger_filter, is_hook) = hook_filters(*kind, query, owner.is_some());
        let sql = format!(
            "SELECT sequence FROM events INDEXED BY {index} WHERE {kind_column}=?1 AND sequence<?2 AND sequence>?3 AND sequence<=?4 AND {predicate}{distinct_hook}{ledger_filter} ORDER BY sequence {} LIMIT ?6",
            if query.ascending { "ASC" } else { "DESC" }
        );
        let mut statement = connection
            .prepare_cached(&sql)
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let bindings: &[&dyn rusqlite::ToSql] = &[
            &kind_value,
            &before,
            &query.after,
            &through,
            &owner,
            &query.limit,
            &cut.ledger_through,
        ];
        let rows = statement
            .query_map(&bindings[..if is_hook { 7 } else { 6 }], |row| {
                row.get::<_, u64>(0)
            })
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        for row in rows {
            sequences.push(row.map_err(|error| storage(error.to_string()))?);
        }
    }
    sequences.sort_unstable();
    sequences.dedup();
    if !query.ascending {
        sequences.reverse();
    }
    sequences.truncate(query.limit);
    headers(connection, &sequences, query.ascending)
}
pub fn summary(
    connection: &Connection,
    start: u64,
    through: u64,
) -> Result<Option<RequestReadSummary>, ConversationStoreError> {
    super::observation_request::validate_start(connection, start, through)?;
    let row: Option<Option<Vec<u8>>> = connection
        .query_row(
            "SELECT observation_summary FROM request_snapshots WHERE started_sequence=?1",
            [start],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    row.map(|bytes| decode(&bytes.ok_or_else(|| storage("native request summary unavailable"))?))
        .transpose()
}
pub fn canonical(
    connection: &Connection,
    cut: &ObservationReadCut,
    position: u64,
) -> Result<TraceCanonicalSummary, ConversationStoreError> {
    if position == 0 || position > cut.ledger_through {
        return Err(ConversationStoreError::InvalidReference(
            "Trace C beyond original cut".into(),
        ));
    }
    canonical_fields_ready(connection, cut, position)?;
    let bytes: Option<Option<Vec<u8>>> = connection
        .query_row_cached(
            "SELECT observation_trace_summary FROM message_ledger WHERE position=?1",
            [position],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut summary: TraceCanonicalSummary = decode(
        &bytes
            .flatten()
            .ok_or_else(|| storage("native canonical Trace summary unavailable"))?,
    )?;
    for call in &mut summary.calls {
        for field in &mut call.fields {
            event::prefer_original_raw(connection, &cut.read.conversation_id, field)?;
        }
    }
    for frontier in &mut summary.collections {
        if frontier.domain == format!("messages.ledger:{position}.tools") {
            frontier.revision = cut.read.journal;
        }
    }
    Ok(summary)
}
fn canonical_fields_ready(
    connection: &Connection,
    cut: &ObservationReadCut,
    position: u64,
) -> Result<(), ConversationStoreError> {
    let committed:Option<u64>=connection.query_row("SELECT sequence FROM events INDEXED BY events_observation_assistant_ledger_idx WHERE observation_assistant_ledger=?1 AND observation_assistant_ledger IS NOT NULL AND sequence<=?2 ORDER BY sequence DESC LIMIT 1",params![position,cut.read.journal],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    if let Some(committed) = committed
        && header(connection, committed, cut.read.journal)?.canonical_fields_ready == Some(false)
    {
        return Err(storage("native canonical Trace fields unavailable"));
    }
    Ok(())
}
pub fn tool_result(
    connection: &Connection,
    cut: &ObservationReadCut,
    occurrence: &rustx_types::events::types::ToolObservationOccurrence,
) -> Result<Option<TraceCanonicalSummary>, ConversationStoreError> {
    if occurrence.ledger_position == 0 || occurrence.ledger_position > cut.ledger_through {
        return Err(ConversationStoreError::InvalidReference(
            "Trace occurrence beyond C cut".into(),
        ));
    }
    let ordinal:u64=connection.query_row("SELECT observation_tool_ordinal FROM canonical_tool_calls INDEXED BY canonical_tool_calls_observation_idx WHERE observation_ledger=?1 AND block_index=?2",params![occurrence.ledger_position,occurrence.block_index.get()],|row|row.get(0)).map_err(|error|crate::sqlite::sqlite_error(&error,"native Trace occurrence unavailable"))?;
    if ordinal != occurrence.tool_ordinal {
        return Err(ConversationStoreError::InvalidReference(
            "Trace occurrence differs from native C".into(),
        ));
    }
    let position:Option<u64>=connection.query_row("SELECT result_ledger_position FROM canonical_tool_calls INDEXED BY canonical_tool_calls_observation_idx WHERE observation_ledger=?1 AND block_index=?2",params![occurrence.ledger_position,occurrence.block_index.get()],|row|row.get(0)).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    position
        .filter(|position| *position <= cut.ledger_through)
        .map(|position| canonical(connection, cut, position))
        .transpose()
}
pub fn proposal(
    connection: &Connection,
    cut: &ObservationReadCut,
    occurrence: &rustx_types::events::types::ToolObservationOccurrence,
) -> Result<TraceToolProposalSummary, ConversationStoreError> {
    if occurrence.ledger_position == 0 || occurrence.ledger_position > cut.ledger_through {
        return Err(ConversationStoreError::InvalidReference(
            "Trace proposal beyond C cut".into(),
        ));
    }
    canonical_fields_ready(connection, cut, occurrence.ledger_position)?;
    let (ordinal,bytes):(u64,Option<Vec<u8>>)=connection.query_row("SELECT observation_tool_ordinal,observation_trace_proposal FROM canonical_tool_calls INDEXED BY canonical_tool_calls_observation_idx WHERE observation_ledger=?1 AND block_index=?2",params![occurrence.ledger_position,occurrence.block_index.get()],|row|Ok((row.get(0)?,row.get(1)?))).map_err(|error|crate::sqlite::sqlite_error(&error,"native Trace proposal occurrence unavailable"))?;
    if ordinal != occurrence.tool_ordinal {
        return Err(ConversationStoreError::InvalidReference(
            "Trace proposal occurrence differs from native C".into(),
        ));
    }
    let mut proposal: TraceToolProposalSummary =
        decode(&bytes.ok_or_else(|| storage("native Trace proposal header unavailable"))?)?;
    for field in &mut proposal.fields {
        event::prefer_original_raw(connection, &cut.read.conversation_id, field)?;
    }
    Ok(proposal)
}
fn value_source(
    field: TraceFieldKind,
    sequence: u64,
    path: Vec<String>,
    value: &impl serde::Serialize,
) -> Result<TraceFieldSource, ConversationStoreError> {
    Ok(TraceFieldSource::Value {
        field,
        domain: format!("journal.{sequence}"),
        item_offset: 0,
        path,
        encoded_bytes: super::observation_request_summary::serialized_bytes(value)?,
    })
}

#[must_use]
pub fn required(event: &rustx_types::events::types::RuntimeEventEnvelope) -> bool {
    match &event.event {
        rustx_types::events::types::RuntimeEvent::ModelRequestStarted { owner, .. }
        | rustx_types::events::types::RuntimeEvent::ModelRequestCompleted { owner, .. }
        | rustx_types::events::types::RuntimeEvent::ModelRequestFailed { owner, .. } => {
            if !matches!(
                owner,
                crate::model::snapshot::ModelRequestOwner::Agent { .. }
            ) {
                return false;
            }
        }
        rustx_types::events::types::RuntimeEvent::AuxiliaryCallStarted { .. }
        | rustx_types::events::types::RuntimeEvent::AuxiliaryCallSettled { .. } => return false,
        _ => {}
    }
    TraceFactKind::parse(super::observation_event::native_kind(&event.event)).is_some()
}

pub fn verify_schema(connection: &Connection) -> Result<(), ConversationStoreError> {
    for sql in [
        "CREATE INDEX publication_streams_message_settlement_idx ON publication_streams(message_id,settlement)",
        "CREATE INDEX events_execution_owner_idx ON events(observation_execution_owner) WHERE observation_execution IS NOT NULL",
        "CREATE INDEX events_trace_owner_idx ON events(observation_trace_owner,observation_kind) WHERE observation_trace_owner IS NOT NULL",
        "CREATE UNIQUE INDEX request_trace_retry_idx ON request_snapshots(observation_step_anchor,observation_retry_number) WHERE observation_step_anchor IS NOT NULL",
        "CREATE UNIQUE INDEX state_observation_children_idx ON state_observation_fields(source_id,parent_path,ordinal)",
        "CREATE INDEX request_trace_catalog_identity_idx ON request_trace_catalogs(provisional_message_id,source_sequence)",
        "CREATE INDEX request_trace_definition_identity_idx ON request_trace_definitions(catalog_id,tool_id,ordinal)",
        "CREATE INDEX request_trace_definition_digest_idx ON request_trace_definitions(catalog_id,tool_identity_digest,ordinal)",
    ] {
        let name = sql
            .split("INDEX ")
            .nth(1)
            .expect("literal index")
            .split_whitespace()
            .next()
            .expect("literal name");
        let actual: Option<String> = connection
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE type='index' AND name=?1",
                [name],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        if actual.as_deref() != Some(sql) {
            return Err(ConversationStoreError::IncompatibleSchema(
                "invalid native Trace index".into(),
            ));
        }
    }
    for sql in catalog::INVALIDATIONS {
        let name = sql.split_whitespace().nth(2).expect("literal trigger");
        let actual: Option<String> = connection
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE type='trigger' AND name=?1",
                [name],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        if actual.as_deref() != Some(sql) {
            return Err(ConversationStoreError::IncompatibleSchema(
                "invalid native Trace catalog invalidation".into(),
            ));
        }
    }
    super::schema::shape::verify_unique_column(
        connection,
        "request_trace_catalog_versions",
        "configuration_digest",
    )?;
    super::schema::shape::verify_unique_columns(
        connection,
        "request_trace_definitions",
        &["catalog_id", "ordinal"],
    )?;
    verify_header_layout(connection)?;
    super::schema::shape::verify_integer_primary_key(
        connection,
        "request_snapshots",
        "started_sequence",
    )?;
    Ok(())
}

fn verify_header_layout(connection: &Connection) -> Result<(), ConversationStoreError> {
    for (table, proof) in [
        (
            "events",
            "CHECK(observation_trace_fact IS NULL OR length(observation_trace_fact)<=49152)",
        ),
        (
            "message_ledger",
            "CHECK(observation_trace_summary IS NULL OR length(observation_trace_summary)<=16384)",
        ),
        (
            "canonical_tool_calls",
            "CHECK(observation_trace_proposal IS NULL OR length(observation_trace_proposal)<=16384)",
        ),
        (
            "canonical_tool_calls",
            "CHECK(observation_definition_ready IN (0,1))",
        ),
        (
            "canonical_tool_calls",
            "CHECK(observation_definition_ordinal IS NULL OR observation_definition_ordinal>=0)",
        ),
        (
            "trace_adoption_members",
            "CHECK(length(identity_digest)=32)",
        ),
        (
            "request_trace_catalog_versions",
            "id INTEGER PRIMARY KEY AUTOINCREMENT",
        ),
        ("request_trace_catalog_versions", "CHECK(tool_count>=0)"),
        ("request_trace_catalog_versions", "CHECK(complete IN (0,1))"),
        (
            "request_trace_catalog_versions",
            "CHECK(typeof(configuration_digest)='text' AND octet_length(configuration_digest)=64)",
        ),
        ("request_trace_catalogs", "CHECK(tool_count>=0)"),
        (
            "request_trace_catalogs",
            "CHECK(length(catalog_witness)=32)",
        ),
        ("request_trace_definitions", "CHECK(ordinal>=0)"),
        (
            "request_trace_definitions",
            "CHECK(length(tool_identity_digest)=32)",
        ),
        (
            "canonical_tool_calls",
            "CHECK(observation_tool_identity_digest IS NULL OR length(observation_tool_identity_digest)=32)",
        ),
        (
            "observation_models",
            "CHECK(request_alias IS NULL OR length(CAST(request_alias AS BLOB))<=512)",
        ),
        (
            "request_trace_contexts",
            "CHECK(length(header_json)<=16384)",
        ),
        (
            "request_snapshots",
            "CAST(observation_source_id AS INTEGER)=started_sequence",
        ),
        (
            "request_source_roots",
            "REFERENCES request_snapshots(started_sequence)",
        ),
    ] {
        let sql: String = connection
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE type='table' AND name=?1",
                [table],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        if !sql.contains(proof) {
            return Err(ConversationStoreError::IncompatibleSchema(
                "invalid native Trace header layout".into(),
            ));
        }
    }
    Ok(())
}

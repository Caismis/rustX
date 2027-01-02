//! Bounded typed read evidence over the existing original J/C/request rows.
use super::{Connection, OptionalExtension, StoreError, params, storage};
use crate::observation::trace::{TraceFieldKind, TraceFieldSource};
use crate::observation::{
    HEADER_ENCODED_MAX, ObservationReadCut, RequestReadSummary, TraceAdoptionClass,
    TraceBootstrapFact, TraceCanonicalSummary, TraceFactData, TraceFactHeader, TraceFactKind,
    TraceFactQuery, TraceFactScope, TraceRequestContextPage, TraceRequestPredecessorHeader,
    TraceTerminalClass, TraceTerminalHeader, TraceToolProposalSummary,
};
use crate::sqlite::statements::FixedStatements;
mod canonical;
mod event;
#[cfg(any(test, feature = "test-hooks"))]
pub(super) use event::producing_request;
mod inspection;
mod request;
pub(super) use event::owner_at;
pub use event::tool_request_owner;
pub(super) use inspection::definition_at;
pub use inspection::{adoption_page, tool_definition};
pub(super) use request::previous_primary;
pub use request::{context, retry_failure};

pub(super) fn compaction_call_ids(
    connection: &Connection,
    cut: &ObservationReadCut,
    operation: &rustx_identity::CompactionOperationId,
    after: Option<u64>,
    limit: usize,
) -> Result<crate::observation::TraceCompactionCallIds, StoreError> {
    if limit == 0 || limit > 32 || after.is_some_and(|value| value == 0 || value > cut.read.journal)
    {
        return Err(StoreError::InvalidReference(
            "invalid Compaction Call page".into(),
        ));
    }
    let sql = "SELECT EXISTS(SELECT 1 FROM event_refs WHERE conversation_id=rustx_conversation_row() AND scope_kind=6 AND ref_key=?1 AND kind_code=24 AND wire_sequence=?2 AND wire_sequence<=?3)";
    if let Some(after) = after {
        let valid: bool = connection
            .query_row(
                sql,
                params![operation.as_str(), after, cut.read.journal],
                |row| row.get(0),
            )
            .map_err(|error| storage(error.to_string()))?;
        if !valid {
            return Err(StoreError::InvalidReference(
                "foreign Compaction Call cursor".into(),
            ));
        }
    }
    let sql = "SELECT count(*) FROM event_refs WHERE conversation_id=rustx_conversation_row() AND scope_kind=6 AND ref_key=?1 AND kind_code=24 AND wire_sequence<=?2";
    let total: u64 = connection
        .query_row(sql, params![operation.as_str(), cut.read.journal], |row| {
            row.get(0)
        })
        .map_err(|error| storage(error.to_string()))?;
    let sql = "SELECT r.wire_sequence, json_extract(e.event_json,'$.call_id') FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=6 AND r.ref_key=?1 AND r.kind_code=24 AND r.wire_sequence>?2 AND r.wire_sequence<=?3 ORDER BY r.wire_sequence LIMIT ?4";
    let mut statement = connection
        .prepare_cached(sql)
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
        .map(|(sequence, id)| (sequence, rustx_identity::AuxiliaryCallId::new(id)))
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
            Self::ContextContributionEmitted => "context_contribution_emitted",
        }
    }
    /// Every native Trace fact kind.
    pub const ALL: [Self; 39] = [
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
        Self::ContextContributionEmitted,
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
                | Self::ContextContributionEmitted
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
fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, StoreError> {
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
fn encode(value: &impl serde::Serialize) -> Result<Vec<u8>, StoreError> {
    rustx_observation::bounded::bounded_bytes(value, HEADER_ENCODED_MAX)
        .ok_or_else(|| storage("native Trace header exceeds bound"))
}
pub(super) fn event_at(
    connection: &Connection,
    sequence: u64,
) -> Result<rustx_events::types::RuntimeEventEnvelope, StoreError> {
    super::journal::find_event_at_sequence(connection, sequence)?
        .ok_or_else(|| StoreError::InvalidReference("trace event is absent".into()))
}

pub fn header(
    connection: &Connection,
    sequence: u64,
    through: u64,
) -> Result<TraceFactHeader, StoreError> {
    if sequence == 0 || sequence > through {
        return Err(StoreError::InvalidReference(
            "Trace source beyond original J cut".into(),
        ));
    }
    #[cfg(any(test, feature = "test-hooks"))]
    HEADER_QUERIES.with(|count| count.set(count.get() + 1));
    let event = event_at(connection, sequence)?;
    let value = event::header_from_event(connection, event)?;
    #[cfg(any(test, feature = "test-hooks"))]
    READ_WORK.with(|work| {
        let (rows, bytes) = work.get();
        work.set((
            rows + 1,
            bytes + serde_json::to_vec(&value).map_or(0, |value| value.len()),
        ));
    });
    Ok(value)
}

fn anchors(
    connection: &Connection,
    cut: &ObservationReadCut,
    query: &TraceFactQuery,
) -> Result<Vec<TraceFactHeader>, StoreError> {
    let order = if query.ascending { "ASC" } else { "DESC" };
    let sql = format!(
        "SELECT t.wire_sequence FROM trace_anchors t
         CROSS JOIN entries e INDEXED BY entries_wire
           ON e.conversation_id=t.conversation_id AND e.wire_sequence=t.wire_sequence
         WHERE t.conversation_id=rustx_conversation_row()
           AND t.wire_sequence>?1 AND t.wire_sequence<=?2
           AND (e.kind_code NOT IN (18,20)
                OR coalesce(e.event_json->>'$.run.ledger_position',0)<=?3)
         ORDER BY t.wire_sequence {order}"
    );
    let through = query.before.map_or(cut.read.journal, |before| {
        cut.read.journal.min(before.saturating_sub(1))
    });
    let mut statement = connection
        .prepare_cached(&sql)
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    let rows = statement
        .query_map(params![query.after, through, cut.ledger_through], |row| {
            row.get(0)
        })
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    let mut page = Vec::with_capacity(query.limit);
    for sequence in rows {
        let sequence = sequence.map_err(|error| super::sqlite_error(&error, error.to_string()))?;
        let fact = header(connection, sequence, through)?;
        if !fact.kind.is_anchor() {
            return Err(storage("Trace anchor index disagrees with Journal fact"));
        }
        if fact.owner_anchor == Some(sequence) {
            page.push(fact);
            if page.len() == query.limit {
                break;
            }
        }
    }
    Ok(page)
}

fn owner_query(kind: TraceFactKind, order: &str, extra: &str) -> Option<String> {
    use TraceFactKind as K;
    let code = super::event_kind_key::code_for_name(kind.as_str())?;
    let sql = match kind {
        K::AttemptCompleted
        | K::AttemptFailed
        | K::AttemptCancelled
        | K::AttemptTimedOut
        | K::AttemptLimitExceeded => format!(
            "SELECT e.wire_sequence FROM entries e INDEXED BY entries_attempt_seq
             WHERE e.conversation_id=rustx_conversation_row()
               AND e.attempt_num=(SELECT attempt_num FROM entries INDEXED BY entries_wire WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?6)
               AND e.kind_code={code} AND e.wire_sequence<?2 AND e.wire_sequence>?3 AND e.wire_sequence<=?4 {extra}
             ORDER BY e.wire_sequence {order} LIMIT ?5"
        ),
        K::TurnCompleted => format!(
            "SELECT r.wire_sequence FROM event_refs r
             WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=19
               AND r.ref_key=(SELECT ref_key FROM event_refs WHERE conversation_id=rustx_conversation_row() AND scope_kind=19 AND wire_sequence=?6 LIMIT 1)
               AND r.kind_code={code} AND r.wire_sequence<?2 AND r.wire_sequence>?3 AND r.wire_sequence<=?4
             ORDER BY r.wire_sequence {order} LIMIT ?5"
        ),
        K::ToolExecutionStarted | K::ToolExecutionCompleted | K::ToolExecutionFailed => format!(
            "SELECT r.wire_sequence FROM tool_call_refs r
             WHERE r.conversation_id=rustx_conversation_row()
               AND (r.call_id, r.attempt_key) = (SELECT call_id, attempt_key FROM tool_call_refs WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?6 LIMIT 1)
               AND r.kind_code={code} AND r.wire_sequence<?2 AND r.wire_sequence>?3 AND r.wire_sequence<=?4
             ORDER BY r.wire_sequence {order} LIMIT ?5"
        ),
        K::ToolMessageCommitted => format!(
            "SELECT r.wire_sequence FROM event_refs r
             WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=2
               AND r.ref_key=(
                    SELECT result.message_id FROM tool_events anchor
                    CROSS JOIN entries assistant INDEXED BY entries_message_ordinal
                      ON assistant.conversation_id=anchor.conversation_id AND assistant.message_ordinal=anchor.ledger
                    CROSS JOIN tool_results tr
                      ON tr.conversation_id=anchor.conversation_id AND tr.assistant_message_id=assistant.message_id AND tr.block_index=anchor.block_index
                    CROSS JOIN entries result ON result.id=tr.entry_id
                    WHERE anchor.conversation_id=rustx_conversation_row() AND anchor.wire_sequence=?6 AND anchor.phase=1
                )
               AND r.kind_code={code} AND r.wire_sequence<?2 AND r.wire_sequence>?3 AND r.wire_sequence<=?4
             ORDER BY r.wire_sequence {order} LIMIT ?5"
        ),
        K::ModelRequestCompleted | K::ModelRequestFailed => format!(
            "SELECT r.wire_sequence FROM event_refs r
             WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=1
               AND r.ref_key=(SELECT event_json->>'$.request_id' FROM entries INDEXED BY entries_wire WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?6)
               AND r.kind_code={code} AND r.wire_sequence<?2 AND r.wire_sequence>?3 AND r.wire_sequence<=?4
             ORDER BY r.wire_sequence {order} LIMIT ?5"
        ),
        K::CompactionCompleted
        | K::CompactionFailed
        | K::CompactionCancelled
        | K::CompactionSkipped
        | K::CompactionOperationUpdated => format!(
            "SELECT r.wire_sequence FROM event_refs r
             WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=5
               AND r.ref_key=(SELECT coalesce(event_json->>'$.operation_id', event_json->>'$.status.operation_id') FROM entries INDEXED BY entries_wire WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?6)
               AND r.kind_code={code} AND r.wire_sequence<?2 AND r.wire_sequence>?3 AND r.wire_sequence<=?4
             ORDER BY r.wire_sequence {order} LIMIT ?5"
        ),
        K::BackgroundTerminalPublished => format!(
            "SELECT r.wire_sequence FROM event_refs r
             WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=7
               AND r.ref_key=(SELECT event_json->>'$.execution_id' FROM entries INDEXED BY entries_wire WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?6)
               AND r.kind_code={code} AND r.wire_sequence<?2 AND r.wire_sequence>?3 AND r.wire_sequence<=?4
             ORDER BY r.wire_sequence {order} LIMIT ?5"
        ),
        K::SubagentTerminalPublished | K::SubagentTerminalSettled => format!(
            "SELECT r.wire_sequence FROM event_refs r
             WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=8
               AND r.ref_key=(SELECT event_json->>'$.subagent_id' FROM entries INDEXED BY entries_wire WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?6)
               AND r.kind_code={code} AND r.wire_sequence<?2 AND r.wire_sequence>?3 AND r.wire_sequence<=?4
             ORDER BY r.wire_sequence {order} LIMIT ?5"
        ),
        K::InteractionSettled => format!(
            "SELECT r.wire_sequence FROM event_refs r
             WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=13
               AND r.ref_key=(SELECT event_json->>'$.interaction_id' FROM entries INDEXED BY entries_wire WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?6)
               AND r.kind_code={code} AND r.wire_sequence<?2 AND r.wire_sequence>?3 AND r.wire_sequence<=?4
             ORDER BY r.wire_sequence {order} LIMIT ?5"
        ),
        _ => return None,
    };
    Some(sql)
}

#[allow(clippy::too_many_lines)]
pub fn facts(
    connection: &Connection,
    cut: &ObservationReadCut,
    query: &TraceFactQuery,
) -> Result<Vec<TraceFactHeader>, StoreError> {
    if query.limit == 0
        || query.limit > 32
        || query.kinds.is_empty()
        || query.kinds.len() > TraceFactKind::ALL.len()
    {
        return Err(StoreError::InvalidReference(
            "invalid bounded Trace fact query".into(),
        ));
    }
    if matches!(query.scope, TraceFactScope::All) && query.kinds == TraceFactKind::anchors() {
        return anchors(connection, cut, query);
    }
    let through = cut.read.journal;
    let owner = match query.scope {
        TraceFactScope::All | TraceFactScope::Agent => None,
        TraceFactScope::Owner { anchor_sequence } => {
            if !header(connection, anchor_sequence, through)?
                .kind
                .is_anchor()
            {
                return Err(StoreError::InvalidReference(
                    "Trace owner is not an original anchor".into(),
                ));
            }
            Some(anchor_sequence)
        }
    };
    let before = query.before.unwrap_or(through.saturating_add(1));
    let mut sequences = Vec::with_capacity(query.limit * query.kinds.len());
    for kind in &query.kinds {
        let request = matches!(
            kind,
            TraceFactKind::ModelRequestStarted
                | TraceFactKind::ModelRequestCompleted
                | TraceFactKind::ModelRequestFailed
        );
        if matches!(query.scope, TraceFactScope::Agent) && !request {
            continue;
        }
        let is_hook = matches!(
            kind,
            TraceFactKind::HookRunStarted | TraceFactKind::HookRunSettled
        );
        let standalone_hook = owner.is_none()
            && *kind == TraceFactKind::HookRunSettled
            && query.kinds.contains(&TraceFactKind::HookRunStarted)
            && query.kinds.iter().all(|kind| kind.is_anchor());
        let execution_start = owner.is_none() && *kind == TraceFactKind::ToolExecutionStarted;
        let check_owner = owner.is_some() || standalone_hook || execution_start;
        let order = if query.ascending { "ASC" } else { "DESC" };
        let sql = if let Some(anchor_seq) = owner
            && matches!(
                kind,
                TraceFactKind::AttemptCompleted
                    | TraceFactKind::AttemptFailed
                    | TraceFactKind::AttemptCancelled
                    | TraceFactKind::AttemptTimedOut
                    | TraceFactKind::AttemptLimitExceeded
            )
            && connection
                .query_row_cached(
                    "SELECT attempt_num IS NULL AND attempt_id IS NOT NULL FROM entries INDEXED BY entries_wire WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?1",
                    [anchor_seq],
                    |row| row.get::<_, bool>(0),
                )
                .optional()
                .map_err(|error| super::sqlite_error(&error, error.to_string()))?
                .unwrap_or(false)
        {
            let code = super::event_kind_key::code_for_name(kind.as_str()).unwrap_or(-1);
            format!(
                "SELECT r.wire_sequence FROM event_refs r
                 WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=16
                   AND r.ref_key=(SELECT attempt_id FROM entries INDEXED BY entries_wire WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?6)
                   AND r.kind_code={code} AND r.wire_sequence<?2 AND r.wire_sequence>?3 AND r.wire_sequence<=?4
                 ORDER BY r.wire_sequence {order} LIMIT ?5"
            )
        } else if let Some(owner_sql) = owner.and_then(|_| owner_query(*kind, order, "")) {
            owner_sql
        } else if request {
            format!(
                "SELECT wire_sequence FROM event_refs WHERE conversation_id=rustx_conversation_row()
                 AND scope_kind=3 AND ref_key='' AND kind_code=?1
                 AND wire_sequence<?2 AND wire_sequence>?3 AND wire_sequence<=?4
                 ORDER BY wire_sequence {order} LIMIT ?5"
            )
        } else if is_hook {
            format!(
                "SELECT wire_sequence FROM entries INDEXED BY entries_kind WHERE conversation_id=rustx_conversation_row() AND kind_code=?1
                 AND wire_sequence<?2 AND wire_sequence>?3 AND wire_sequence<=?4
                 AND COALESCE(json_extract(event_json,'$.run.ledger_position'),0)<=?6
                 ORDER BY wire_sequence {order} LIMIT ?5"
            )
        } else {
            format!(
                "SELECT wire_sequence FROM entries INDEXED BY entries_kind WHERE conversation_id=rustx_conversation_row() AND kind_code=?1
                 AND wire_sequence<?2 AND wire_sequence>?3 AND wire_sequence<=?4
                 ORDER BY wire_sequence {order} LIMIT ?5"
            )
        };
        let kind_value = rusqlite::types::Value::Integer(
            super::event_kind_key::code_for_name(kind.as_str()).unwrap_or(-1),
        );
        let limit = if check_owner {
            -1
        } else {
            i64::try_from(query.limit).expect("bounded Trace limit")
        };
        let bindings: &[&dyn rusqlite::ToSql] = &[
            &kind_value,
            &before,
            &query.after.max(owner.unwrap_or(1) - 1),
            &through,
            &limit,
            &if is_hook {
                cut.ledger_through
            } else {
                owner.unwrap_or_default()
            },
        ];
        let has_owner = owner.is_some() && owner_query(*kind, order, "").is_some();
        let mut statement = connection
            .prepare_cached(&sql)
            .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
        let rows = statement
            .query_map(
                &bindings[..if is_hook || has_owner { 6 } else { 5 }],
                |row| row.get::<_, u64>(0),
            )
            .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
        let mut accepted = 0;
        for sequence in rows {
            let sequence =
                sequence.map_err(|error| super::sqlite_error(&error, error.to_string()))?;
            if check_owner {
                let anchor = event::owner_at(connection, sequence)?;
                if anchor != owner.or(Some(sequence)) {
                    continue;
                }
            }
            sequences.push(sequence);
            accepted += 1;
            if accepted == query.limit {
                break;
            }
        }
    }
    sequences.sort_unstable();
    sequences.dedup();
    if !query.ascending {
        sequences.reverse();
    }
    sequences.truncate(query.limit);
    sequences
        .into_iter()
        .map(|sequence| header(connection, sequence, through))
        .collect()
}
pub fn summary(
    connection: &Connection,
    start: u64,
    through: u64,
) -> Result<Option<RequestReadSummary>, StoreError> {
    super::observation_request::validate_start(connection, start, through)?;
    let json: Option<Option<String>> = connection.query_row_cached(
        "SELECT request_summary FROM request_documents WHERE kind='request' AND wire_sequence=?1",
        [start], |row| row.get(0),
    ).optional().map_err(|error| storage(error.to_string()))?;
    json.map(|json| {
        let json = json.ok_or_else(|| storage("native request summary unavailable"))?;
        decode(json.as_bytes())
    })
    .transpose()
}
pub fn canonical(
    connection: &Connection,
    cut: &ObservationReadCut,
    position: u64,
) -> Result<TraceCanonicalSummary, StoreError> {
    if position == 0 || position > cut.ledger_through {
        return Err(StoreError::InvalidReference(
            "Trace C beyond original cut".into(),
        ));
    }
    let (id, json): (String, String) = connection.query_row_cached(
        "SELECT message_id,resolved_message_json FROM canonical_messages WHERE coalesce(wire_conversation_id,rustx_conversation())=?1 AND message_ordinal=?2",
        params![cut.read.conversation_id.as_str(), position],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    let message: super::MessageBlock = super::decode(&json, "canonical Trace message")?;
    if message.id().as_str() != id {
        return Err(storage(
            "canonical Trace message disagrees with entry identity",
        ));
    }
    let mut summary =
        canonical::summary(connection, &cut.read.conversation_id, position, &message)?;
    for frontier in &mut summary.collections {
        if frontier.domain == format!("messages.ledger:{position}.tools") {
            frontier.revision = cut.read.journal;
        }
    }
    Ok(summary)
}
pub fn tool_result(
    connection: &Connection,
    cut: &ObservationReadCut,
    occurrence: &rustx_events::types::ToolObservationOccurrence,
) -> Result<Option<TraceCanonicalSummary>, StoreError> {
    if occurrence.ledger_position == 0 || occurrence.ledger_position > cut.ledger_through {
        return Err(StoreError::InvalidReference(
            "Trace occurrence beyond C cut".into(),
        ));
    }
    let owner = super::canonical::tools::assistant(connection, occurrence.ledger_position)?;
    let (ordinal, _) = super::canonical::tools::call_at(&owner, occurrence.block_index)?;
    if ordinal != occurrence.tool_ordinal {
        return Err(StoreError::InvalidReference(
            "Trace occurrence differs from native C".into(),
        ));
    }
    let position =
        super::canonical::tools::result_position(connection, &owner.id, occurrence.block_index)?;
    position
        .filter(|position| *position <= cut.ledger_through)
        .map(|position| canonical(connection, cut, position))
        .transpose()
}
pub fn proposal(
    connection: &Connection,
    cut: &ObservationReadCut,
    occurrence: &rustx_events::types::ToolObservationOccurrence,
) -> Result<TraceToolProposalSummary, StoreError> {
    if occurrence.ledger_position == 0 || occurrence.ledger_position > cut.ledger_through {
        return Err(StoreError::InvalidReference(
            "Trace proposal beyond C cut".into(),
        ));
    }
    let owner = super::canonical::tools::assistant(connection, occurrence.ledger_position)?;
    let (ordinal, call) = super::canonical::tools::call_at(&owner, occurrence.block_index)?;
    if ordinal != occurrence.tool_ordinal {
        return Err(StoreError::InvalidReference(
            "Trace proposal occurrence differs from native C".into(),
        ));
    }
    let proposal = canonical::proposal_from(
        connection,
        &cut.read.conversation_id,
        occurrence.ledger_position,
        occurrence.block_index.get(),
        ordinal,
        call,
    )?;
    encode(&proposal)?;
    Ok(proposal)
}
fn value_source(
    field: TraceFieldKind,
    sequence: u64,
    path: Vec<String>,
    value: &impl serde::Serialize,
) -> Result<TraceFieldSource, StoreError> {
    Ok(TraceFieldSource::Value {
        field,
        domain: format!("journal.{sequence}"),
        item_offset: 0,
        path,
        encoded_bytes: super::observation_request_summary::serialized_bytes(value)?,
    })
}

#[must_use]
pub fn required(event: &rustx_events::types::RuntimeEventEnvelope) -> bool {
    match &event.event {
        rustx_events::types::RuntimeEvent::ModelRequestStarted { owner, .. }
        | rustx_events::types::RuntimeEvent::ModelRequestCompleted { owner, .. }
        | rustx_events::types::RuntimeEvent::ModelRequestFailed { owner, .. } => {
            if !matches!(
                owner,
                rustx_model::snapshot::ModelRequestOwner::Agent { .. }
            ) {
                return false;
            }
        }
        rustx_events::types::RuntimeEvent::AuxiliaryCallStarted { .. }
        | rustx_events::types::RuntimeEvent::AuxiliaryCallSettled { .. } => return false,
        _ => {}
    }
    TraceFactKind::parse(super::observation_event::native_kind(&event.event)).is_some()
}

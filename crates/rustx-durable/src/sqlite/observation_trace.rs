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
mod event;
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
            "SELECT EXISTS(SELECT 1 FROM entries INDEXED BY entries_journal_auxiliary_compaction_kind_idx WHERE conversation_id=rustx_conversation_row() AND {PREDICATE} AND wire_sequence=?2 AND wire_sequence<=?3)"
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
        "SELECT count(*) FROM entries INDEXED BY entries_journal_auxiliary_compaction_kind_idx WHERE conversation_id=rustx_conversation_row() AND {PREDICATE} AND wire_sequence<=?2"
    );
    let total: u64 = connection
        .query_row(&sql, params![operation.as_str(), cut.read.journal], |row| {
            row.get(0)
        })
        .map_err(|error| storage(error.to_string()))?;
    let sql = format!(
        "SELECT wire_sequence, json_extract(event_json,'$.event.call_id') FROM entries INDEXED BY entries_journal_auxiliary_compaction_kind_idx WHERE conversation_id=rustx_conversation_row() AND {PREDICATE} AND wire_sequence>?2 AND wire_sequence<=?3 ORDER BY wire_sequence LIMIT ?4"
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
pub(super) fn event_at(
    connection: &Connection,
    sequence: u64,
) -> Result<rustx_types::events::types::RuntimeEventEnvelope, ConversationStoreError> {
    let source: Option<(String, Vec<u8>, String)> = connection
        .query_row_cached(
            "SELECT event_json,event_json_digest,wire_conversation_id FROM conversation_entries
             WHERE wire_sequence=?1 AND wire_conversation_id=rustx_conversation()",
            [sequence],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    let (json, digest, scope) = source.ok_or_else(|| {
        ConversationStoreError::InvalidReference("original Trace J absent".into())
    })?;
    if digest != super::observation_event::event_digest(&json) {
        return Err(storage("Trace source differs from Journal fact"));
    }
    let event: rustx_types::events::types::RuntimeEventEnvelope =
        super::decode(&json, "Trace event")?;
    if event.sequence != sequence || event.conversation_id.as_str() != scope {
        return Err(storage("Trace envelope disagrees with Journal position"));
    }
    Ok(event)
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
) -> Result<Vec<TraceFactHeader>, ConversationStoreError> {
    let order = if query.ascending { "ASC" } else { "DESC" };
    let sql = format!(
        "SELECT wire_sequence FROM entries INDEXED BY entries_journal_trace_anchors_idx
         WHERE conversation_id=rustx_conversation_row() AND trace_anchor_total IS NOT NULL
           AND wire_sequence>?1 AND wire_sequence<=?2
           AND (event_kind_key NOT IN ('hook_run_started','hook_run_settled')
                OR coalesce(event_json->>'$.event.run.ledger_position',0)<=?3)
         ORDER BY wire_sequence {order}"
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

fn owner_index(kind: TraceFactKind) -> Option<(&'static str, String)> {
    use TraceFactKind as K;
    let same = |columns: &str| {
        format!(
            " AND ({columns})=(SELECT {columns} FROM conversation_entries WHERE wire_sequence=?6)"
        )
    };
    Some(match kind {
        K::AttemptCompleted
        | K::AttemptFailed
        | K::AttemptCancelled
        | K::AttemptTimedOut
        | K::AttemptLimitExceeded => ("entries_journal_attempt_kind_idx", same("attempt_key")),
        K::TurnCompleted => ("entries_journal_step_kind_idx", same("attempt_key,turn_key")),
        K::ToolExecutionStarted | K::ToolExecutionCompleted | K::ToolExecutionFailed => (
            "entries_journal_observation_tool_idx",
            " AND event_tool_call_id IS NOT NULL AND (event_tool_call_id,attempt_key) IS
                   (SELECT event_tool_call_id,attempt_key FROM conversation_entries WHERE wire_sequence=?6)".into(),
        ),
        K::ToolMessageCommitted => ("entries_journal_message_id_kind_idx", " AND event_message_id=(
                    SELECT result.message_id FROM conversation_entries anchor
                    CROSS JOIN conversation_entries assistant ON assistant.message_ordinal=anchor.observation_tool_ledger
                    CROSS JOIN entries result INDEXED BY entries_tool_result_idx ON result.conversation_id=anchor.conversation_id
                    WHERE anchor.wire_sequence=?6 AND anchor.observation_tool_phase=1
                      AND CASE WHEN json_valid(result.message_json) THEN json_extract(result.message_json,'$.role') END='tool'
                      AND json_extract(result.message_json,'$.occurrence.assistant_message_id')=assistant.message_id
                      AND json_extract(result.message_json,'$.occurrence.block_index')=anchor.observation_tool_block
                )".into()),
        K::ModelRequestCompleted | K::ModelRequestFailed => {
            ("entries_journal_request_id_kind_idx", same("event_request_id"))
        }
        K::CompactionCompleted
        | K::CompactionFailed
        | K::CompactionCancelled
        | K::CompactionSkipped
        | K::CompactionOperationUpdated => (
            "entries_journal_compaction_operation_kind_idx",
            same("event_operation_id"),
        ),
        K::BackgroundTerminalPublished => (
            "entries_journal_execution_id_kind_idx",
            same("event_execution_id"),
        ),
        K::SubagentTerminalPublished | K::SubagentTerminalSettled => {
            ("entries_journal_subagent_id_kind_idx", same("event_subagent_id"))
        }
        K::InteractionSettled => (
            "entries_journal_interaction_id_kind_idx",
            same("event_interaction_id"),
        ),
        _ => return None,
    })
}

#[allow(clippy::too_many_lines)]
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
                return Err(ConversationStoreError::InvalidReference(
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
        let (index, scope) = owner.and_then(|_| owner_index(*kind)).unwrap_or_else(|| {
            let index = if request {
                "entries_journal_primary_request_kind_idx"
            } else {
                "entries_journal_kind_idx"
            };
            (index, String::new())
        });
        let encoded = matches!(
            index,
            "entries_journal_kind_idx"
                | "entries_journal_attempt_kind_idx"
                | "entries_journal_observation_tool_idx"
        );
        let sql = format!(
            "SELECT wire_sequence FROM entries INDEXED BY {index} WHERE conversation_id=rustx_conversation_row() AND {column}=?1
             AND wire_sequence<?2 AND wire_sequence>?3 AND wire_sequence<=?4 {filter}{scope}
             ORDER BY wire_sequence {order} LIMIT ?5",
            column = if encoded { "event_kind_key" } else { "event_kind" },
            filter = if request {
                "AND event_owner_kind='agent'"
            } else if is_hook {
                "AND COALESCE(json_extract(event_json,'$.event.run.ledger_position'),0)<=?6"
            } else {
                ""
            },
            order = if query.ascending { "ASC" } else { "DESC" },
        );
        let kind_value = if encoded {
            super::event_kind_key::parameter(kind.as_str())
        } else {
            rusqlite::types::Value::Text(kind.as_str().into())
        };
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
        let mut statement = connection
            .prepare_cached(&sql)
            .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
        let rows = statement
            .query_map(
                &bindings[..if is_hook || !scope.is_empty() { 6 } else { 5 }],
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
) -> Result<Option<RequestReadSummary>, ConversationStoreError> {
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
) -> Result<TraceCanonicalSummary, ConversationStoreError> {
    if position == 0 || position > cut.ledger_through {
        return Err(ConversationStoreError::InvalidReference(
            "Trace C beyond original cut".into(),
        ));
    }
    let (id, json): (String, String) = connection.query_row_cached(
        "SELECT message_id,resolved_message_json FROM canonical_messages WHERE wire_conversation_id=?1 AND message_ordinal=?2",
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
    occurrence: &rustx_types::events::types::ToolObservationOccurrence,
) -> Result<Option<TraceCanonicalSummary>, ConversationStoreError> {
    if occurrence.ledger_position == 0 || occurrence.ledger_position > cut.ledger_through {
        return Err(ConversationStoreError::InvalidReference(
            "Trace occurrence beyond C cut".into(),
        ));
    }
    let owner = super::canonical::tools::assistant(connection, occurrence.ledger_position)?;
    let (ordinal, _) = super::canonical::tools::call_at(&owner, occurrence.block_index)?;
    if ordinal != occurrence.tool_ordinal {
        return Err(ConversationStoreError::InvalidReference(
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
    occurrence: &rustx_types::events::types::ToolObservationOccurrence,
) -> Result<TraceToolProposalSummary, ConversationStoreError> {
    if occurrence.ledger_position == 0 || occurrence.ledger_position > cut.ledger_through {
        return Err(ConversationStoreError::InvalidReference(
            "Trace proposal beyond C cut".into(),
        ));
    }
    let owner = super::canonical::tools::assistant(connection, occurrence.ledger_position)?;
    let (ordinal, call) = super::canonical::tools::call_at(&owner, occurrence.block_index)?;
    if ordinal != occurrence.tool_ordinal {
        return Err(ConversationStoreError::InvalidReference(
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

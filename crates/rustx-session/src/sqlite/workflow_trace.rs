//! Original Workflow node admissions and field selectors at one immutable cut.
use super::{Connection, OptionalExtension, StoreError, params, storage};
use crate::observation::trace::{TraceFieldKind, TraceFieldSource, TraceTiming};
use crate::observation::{
    ObservationReadCut, WorkflowNodeTraceState, WorkflowTraceNode, WorkflowTraceNodes,
};
use crate::sqlite::statements::FixedStatements;

#[cfg(test)]
mod query_work;

pub const TOOL_START_SQL: &str = concat!(
    "SELECT wire_sequence FROM tool_call_refs WHERE conversation_id=rustx_conversation_row() AND call_id=?1 AND attempt_key=rustx_attempt_key_text(?2) AND kind_code=",
    journal_key!(tool_execution_started),
    " AND wire_sequence<=?3 LIMIT 2"
);

const RUN_END_SQL: &str = "SELECT min(wire_sequence) FROM event_refs WHERE conversation_id=rustx_conversation_row() AND scope_kind=9 AND ref_key=?1 AND kind_code IN (62,63,64) AND wire_sequence>?2 AND wire_sequence<=?3";
const RUN_TOTAL_SQL: &str = "SELECT count(*) FROM event_refs WHERE conversation_id=rustx_conversation_row() AND scope_kind=10 AND ref_key=?3 AND kind_code=53 AND wire_sequence>?1 AND wire_sequence<=?2";
const RUN_REVISION_SQL: &str = "SELECT max(wire_sequence) FROM event_refs WHERE conversation_id=rustx_conversation_row() AND scope_kind=10 AND ref_key=?3 AND kind_code IN (53,56,58) AND wire_sequence>?1 AND wire_sequence<=?2";
const RUN_NODES_SQL: &str = "SELECT r.wire_sequence,e.event_timestamp,CASE WHEN octet_length(e.event_json->'$.instance')<=8192 THEN e.event_json->'$.instance' END FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=10 AND r.ref_key=?3 AND r.kind_code=53 AND r.wire_sequence>?1 AND r.wire_sequence<=?2 ORDER BY r.wire_sequence LIMIT ?4 OFFSET ?5";
const NODE_VISIT_SQL: &str = "SELECT r.wire_sequence,e.event_timestamp FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=11 AND r.ref_key=?3 AND r.kind_code=53 AND r.wire_sequence>?1 AND r.wire_sequence<=?2 ORDER BY r.wire_sequence ASC LIMIT 1";
const NODE_TERMINAL_SQL: &str = "SELECT e.event_timestamp,json_extract(e.event_json,'$.outcome') FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=11 AND r.ref_key=?3 AND r.kind_code=58 AND r.wire_sequence>?1 AND r.wire_sequence<=?2 ORDER BY r.wire_sequence DESC LIMIT 1";
const NODE_IO_SQL: &str = "SELECT r.wire_sequence,json_extract(e.event_json,'$.kind'),substr(json_extract(e.event_json,'$.value'),1,192),CASE WHEN json_type(e.event_json,'$.value')='text' THEN octet_length(json_quote(json_extract(e.event_json,'$.value'))) END FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=11 AND r.ref_key=?4 AND r.kind_code=?1 AND r.wire_sequence>?2 AND r.wire_sequence<=?3 ORDER BY r.wire_sequence LIMIT 1";
pub const RUN_START_SQL: &str = "SELECT wire_sequence FROM event_refs WHERE conversation_id=rustx_conversation_row() AND scope_kind=9 AND ref_key=?1 AND kind_code=47 AND wire_sequence<=?2 ORDER BY wire_sequence ASC LIMIT 1";
pub const INSTANCE_JSON_MAX: usize = 8192;

fn run_through(
    connection: &Connection,
    run: &str,
    start: u64,
    journal_cut: u64,
) -> Result<u64, StoreError> {
    let end: Option<u64> = connection
        .query_row(
            RUN_END_SQL,
            params![
                run,
                super::seq_to_i64(start)?,
                super::seq_to_i64(journal_cut)?
            ],
            |row| row.get(0),
        )
        .map_err(|error| storage(error.to_string()))?;
    Ok(end.unwrap_or(journal_cut))
}

pub fn validate_run_id(
    conversation_id: &rustx_identity::ConversationId,
    run_id: &rustx_transcript::runtime::workflow::WorkflowRunId,
) -> Result<String, StoreError> {
    if run_id.conversation_id != *conversation_id {
        return Err(StoreError::InvalidReference(
            "Workflow run belongs to another conversation".into(),
        ));
    }
    if !run_id.origin.has_valid_components()
        || run_id.conversation_id.as_str().len()
            > rustx_transcript::runtime::workflow::MAX_RUN_ID_COMPONENT_BYTES
    {
        return Err(StoreError::InvalidReference(
            "Workflow run identity exceeds admitted bounds".into(),
        ));
    }
    serde_json::to_string(run_id).map_err(|error| storage(error.to_string()))
}

fn validate_instance(
    conversation_id: &rustx_identity::ConversationId,
    instance: &rustx_transcript::runtime::workflow::WorkflowNodeInstance,
) -> Result<(String, String), StoreError> {
    let run = validate_run_id(conversation_id, &instance.block.run)?;
    if instance.node.is_empty()
        || instance.node.len() > INSTANCE_JSON_MAX
        || !instance.block.has_valid_nesting()
        || instance
            .block
            .definition
            .blocks
            .iter()
            .any(|part| part.is_empty() || part.len() > INSTANCE_JSON_MAX)
    {
        return Err(StoreError::InvalidReference(
            "Workflow node instance exceeds admitted bounds".into(),
        ));
    }
    let encoded = serde_json::to_string(instance).map_err(|error| storage(error.to_string()))?;
    if encoded.len() > INSTANCE_JSON_MAX {
        return Err(StoreError::ObservationCapacityExceeded);
    }
    Ok((run, encoded))
}

pub fn visit(
    connection: &Connection,
    conversation_id: &rustx_identity::ConversationId,
    cut: &ObservationReadCut,
    instance: &rustx_transcript::runtime::workflow::WorkflowNodeInstance,
) -> Result<Option<WorkflowTraceNode>, StoreError> {
    let (run, encoded) = validate_instance(conversation_id, instance)?;
    let Some(start): Option<u64> = connection
        .query_row(
            RUN_START_SQL,
            params![run, super::seq_to_i64(cut.read.journal)?],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage(error.to_string()))?
    else {
        return Ok(None);
    };
    let binding = super::workflow_documents::read_binding(
        connection,
        conversation_id,
        start,
        &instance.block.run,
    )?
    .ok_or_else(invalid)?;
    if instance.block.definition.blocks.len() / 2 > binding.policy.compile.block_depth {
        return Err(invalid());
    }
    let through = run_through(connection, &run, start, cut.read.journal)?;
    let Some((sequence, timestamp)): Option<(u64, String)> = connection
        .query_row(
            NODE_VISIT_SQL,
            params![
                super::seq_to_i64(start)?,
                super::seq_to_i64(through)?,
                encoded
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| storage(error.to_string()))?
    else {
        return Ok(None);
    };
    let call: Option<String> = connection
        .query_row(
            "SELECT event_json->>'$.tool_call_id' FROM entries INDEXED BY entries_wire WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?1",
            [start],
            |row| row.get(0),
        )
        .map_err(|error| storage(error.to_string()))?;
    let request = owning_request(
        connection,
        parent_tool(connection, &instance.block.run, call.as_deref(), start)?,
    )?;
    node(
        connection,
        sequence,
        &timestamp,
        Some(encoded),
        through,
        request,
    )
    .map(Some)
}
const NODE_OWNERSHIP_SQL: &str = "SELECT json_extract(e.event_json,'$.subagent_id'),json_extract(e.event_json,'$.child_agent_id') FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=12 AND r.ref_key=?3 AND r.kind_code=42 AND json_extract(e.event_json,'$.ownership')='workflow' AND json_extract(e.event_json,'$.origin.kind')='workflow' AND r.wire_sequence>?1 AND r.wire_sequence<=?2 ORDER BY r.wire_sequence ASC LIMIT 1";
const NODE_ADMITTED_SQL: &str = "SELECT json_extract(e.event_json,'$.subagent_id') FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=12 AND r.ref_key=?3 AND r.kind_code=59 AND r.wire_sequence>?1 AND r.wire_sequence<=?2 ORDER BY r.wire_sequence ASC LIMIT 1";
const NODE_OWNERSHIP_BY_SUBAGENT_SQL: &str = "SELECT json_extract(e.event_json,'$.child_agent_id') FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=8 AND r.ref_key=?1 AND r.kind_code=42 AND json_extract(e.event_json,'$.ownership')='workflow' AND json_extract(e.event_json,'$.origin.kind')='workflow' AND json_extract(e.event_json,'$.origin.node_id')=?3 AND r.wire_sequence<=?2 ORDER BY r.wire_sequence ASC LIMIT 1";

fn invalid() -> StoreError {
    StoreError::InvalidReference("invalid original Workflow node selection".into())
}

fn parent_tool(
    connection: &Connection,
    run: &rustx_transcript::runtime::workflow::WorkflowRunId,
    call: Option<&str>,
    start: u64,
) -> Result<Option<u64>, StoreError> {
    let (Some(attempt), Some(call)) = (run.origin.attempt_id(), call) else {
        return Ok(None);
    };
    let mut query = connection
        .prepare_cached(TOOL_START_SQL)
        .map_err(|error| storage(error.to_string()))?;
    let parents = query
        .query_map(params![call, attempt.as_str(), start], |row| row.get(0))
        .map_err(|error| storage(error.to_string()))?
        .collect::<Result<Vec<u64>, _>>()
        .map_err(|error| storage(error.to_string()))?;
    match parents.as_slice() {
        [sequence] => super::observation_trace::owner_at(connection, *sequence),
        _ => Ok(None),
    }
}

fn owning_request(connection: &Connection, parent: Option<u64>) -> Result<Option<u64>, StoreError> {
    let Some(parent) = parent else {
        return Ok(None);
    };
    connection.query_row_cached(
        "SELECT r.wire_sequence FROM entries e INDEXED BY entries_wire
           JOIN tool_events te ON te.conversation_id=e.conversation_id AND te.wire_sequence=e.wire_sequence
           JOIN entries m INDEXED BY entries_message_ordinal ON m.conversation_id=te.conversation_id AND m.message_ordinal=te.ledger
           JOIN request_documents r ON r.scope=m.conversation_id AND r.kind='request' AND r.key=m.producing_request_id
         WHERE e.conversation_id=rustx_conversation_row() AND e.wire_sequence=?1 AND e.kind_code=17 AND r.wire_sequence<e.wire_sequence",
        [parent], |row| row.get(0),
    ).optional().map(Option::flatten).map_err(|error| storage(error.to_string()))
}

pub fn page(
    connection: &Connection,
    cut: &ObservationReadCut,
    start: u64,
    offset: u64,
    limit: usize,
) -> Result<WorkflowTraceNodes, StoreError> {
    if start == 0 || start > cut.read.journal || limit > 32 {
        return Err(invalid());
    }
    let run: Option<String> = connection.query_row(
        "SELECT CASE WHEN octet_length(event_json->'$.run_id')<=8192 THEN event_json->'$.run_id' END FROM entries INDEXED BY entries_wire WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?1 AND kind_code=47",
        [start], |row| row.get(0)).optional().map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?.flatten();
    let run = run.ok_or_else(invalid)?;
    let (workflow_id, call_id): (String, Option<String>) = connection
        .query_row(
            "SELECT json_extract(event_json,'$.workflow_id'),json_extract(event_json,'$.tool_call_id') FROM entries INDEXED BY entries_wire WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?1",
            [start],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let run_id: rustx_transcript::runtime::workflow::WorkflowRunId =
        serde_json::from_str(&run).map_err(|error| storage(error.to_string()))?;
    let workflow_id = rustx_transcript::runtime::workflow::WorkflowId::parse(&workflow_id)
        .map_err(|error| storage(error.to_string()))?;
    let binding = super::workflow_documents::read_binding(
        connection,
        &run_id.conversation_id,
        start,
        &run_id,
    )?
    .ok_or_else(invalid)?;
    let parent_sequence = parent_tool(connection, &run_id, call_id.as_deref(), start)?;
    let request = owning_request(connection, parent_sequence)?;
    let through = run_through(connection, &run, start, cut.read.journal)?;
    let total: u64 = connection
        .query_row(RUN_TOTAL_SQL, params![start, through, run], |row| {
            row.get(0)
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let revision: Option<u64> = connection
        .query_row(RUN_REVISION_SQL, params![start, through, run], |row| {
            row.get(0)
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut statement = connection
        .prepare_cached(RUN_NODES_SQL)
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let starts = statement
        .query_map(params![start, through, run, limit as u64, offset], |row| {
            Ok((
                row.get::<_, u64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| storage(error.to_string()))?;
    let mut nodes = Vec::with_capacity(starts.len());
    for (sequence, timestamp, instance) in starts {
        let row = node(connection, sequence, &timestamp, instance, through, request)?;
        if !row.instance.block.has_valid_nesting()
            || row.instance.block.definition.blocks.len() / 2 > binding.policy.compile.block_depth
        {
            return Err(invalid());
        }
        nodes.push(row);
    }
    let next = offset.saturating_add(nodes.len() as u64);
    Ok(WorkflowTraceNodes {
        revision: revision.unwrap_or(start),
        run_id,
        workflow_id,
        parent_sequence,
        total,
        nodes,
        next_offset: (next < total).then_some(next),
    })
}

fn node(
    connection: &Connection,
    sequence: u64,
    timestamp: &str,
    instance: Option<String>,
    through: u64,
    request: Option<u64>,
) -> Result<WorkflowTraceNode, StoreError> {
    let instance = instance.ok_or(StoreError::ObservationCapacityExceeded)?;
    let input = io(
        connection,
        sequence,
        through,
        &instance,
        "workflow_node_input_recorded",
        TraceFieldKind::Arguments,
    )?;
    let output = io(
        connection,
        sequence,
        through,
        &instance,
        "workflow_node_output_recorded",
        TraceFieldKind::Result,
    )?;
    let ending: Option<(String, String)> = connection
        .query_row(
            NODE_TERMINAL_SQL,
            params![sequence, through, instance],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let started_at = timestamp
        .parse::<chrono::DateTime<chrono::Utc>>()
        .map_err(|error| storage(error.to_string()))?;
    let (state, ended_at) = match ending {
        Some((time, outcome)) => (
            WorkflowNodeTraceState::Settled {
                outcome: serde_json::from_value(serde_json::Value::String(outcome))
                    .map_err(|error| storage(error.to_string()))?,
            },
            Some(
                time.parse::<chrono::DateTime<chrono::Utc>>()
                    .map_err(|error| storage(error.to_string()))?,
            ),
        ),
        None => (WorkflowNodeTraceState::Incomplete, None),
    };
    let kind: Option<rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind> = input
        .as_ref()
        .and_then(|io| io.kind.clone())
        .map(|kind| serde_json::from_value(serde_json::Value::String(kind)))
        .transpose()
        .map_err(|error| storage(error.to_string()))?;
    let (child, child_agent_id) = if matches!(
        kind,
        None | Some(rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Agent)
    ) {
        child_ref(connection, sequence, through, &instance)?
    } else {
        (None, None)
    };
    let definition = match (kind, request) {
        (
            Some(rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind::Tool),
            Some(request),
        ) => {
            let tool: Option<String> = connection
                .query_row_cached(
                    "SELECT event_json->>'$.tool_id' FROM entries INDEXED BY entries_kind
                 WHERE conversation_id=rustx_conversation_row() AND kind_code=22 AND wire_sequence>?1 AND wire_sequence<=?2
                 AND event_json->'$.invocation_id.node'=?3
                 ORDER BY wire_sequence LIMIT 1",
                    params![sequence, through, instance],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| storage(error.to_string()))?;
            tool.and_then(|id| {
                super::observation_trace::definition_at(connection, request, &id)
                    .ok()
                    .flatten()
            })
        }
        _ => None,
    };
    Ok(WorkflowTraceNode {
        id: format!("workflow-node:{sequence}"),
        instance: serde_json::from_str(&instance).map_err(|error| storage(error.to_string()))?,
        kind,
        state,
        timing: TraceTiming {
            started_at,
            ended_at,
            duration_ms: ended_at
                .map(|end| u64::try_from((end - started_at).num_milliseconds()).unwrap_or(0)),
        },
        input: input.as_ref().and_then(|io| io.field.clone()),
        output: output.as_ref().and_then(|io| io.field.clone()),
        definition,
        input_preview: input.as_ref().and_then(|io| io.preview.clone()),
        output_preview: output.as_ref().and_then(|io| io.preview.clone()),
        input_omitted: input.is_some_and(|io| io.field.is_none()),
        output_omitted: output.is_some_and(|io| io.field.is_none()),
        child,
        child_agent_id,
    })
}

fn child_ref(
    connection: &Connection,
    start: u64,
    through: u64,
    instance: &str,
) -> Result<
    (
        Option<rustx_identity::SubagentId>,
        Option<rustx_identity::AgentId>,
    ),
    StoreError,
> {
    let ownership: Option<(String, String)> = connection
        .query_row(
            NODE_OWNERSHIP_SQL,
            params![start, through, instance],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| storage(error.to_string()))?;
    if let Some((subagent_id, agent_id)) = ownership {
        return Ok((
            Some(rustx_identity::SubagentId::new(subagent_id)),
            Some(rustx_identity::AgentId::new(agent_id)),
        ));
    }
    let admitted: Option<String> = connection
        .query_row(
            NODE_ADMITTED_SQL,
            params![start, through, instance],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage(error.to_string()))?;
    let Some(subagent_id) = admitted else {
        return Ok((None, None));
    };
    let agent_id: Option<String> = connection
        .query_row(
            NODE_OWNERSHIP_BY_SUBAGENT_SQL,
            params![subagent_id.as_str(), through, instance],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage(error.to_string()))?;
    Ok((
        Some(rustx_identity::SubagentId::new(subagent_id)),
        agent_id.map(rustx_identity::AgentId::new),
    ))
}

type IoHeader = (u64, Option<String>, Option<String>, Option<u64>);
struct Io {
    field: Option<TraceFieldSource>,
    preview: Option<String>,
    kind: Option<String>,
}
fn io(
    connection: &Connection,
    start: u64,
    through: u64,
    instance: &str,
    event: &str,
    field: TraceFieldKind,
) -> Result<Option<Io>, StoreError> {
    let kind_code = crate::sqlite::event_kind_key::code_for_name(event).unwrap_or(-1);
    let row: Option<IoHeader> = connection
        .query_row(
            NODE_IO_SQL,
            params![kind_code, start, through, instance],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    Ok(row.map(|(sequence, kind, preview, length)| Io {
        kind,
        preview,
        field: length.map(|encoded_bytes| TraceFieldSource::Value {
            field,
            domain: format!("journal.{sequence}"),
            item_offset: 0,
            path: vec!["event".into(), "value".into()],
            encoded_bytes,
        }),
    }))
}

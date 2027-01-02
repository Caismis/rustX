use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::MessageId;
use rustx_transcript::message::types::ContentBlockIndex;
use rustx_transcript::tools::invocation::{InvocationFact, NativeInvocationFact};
use rustx_transcript::tools::types::{ToolExecutionStatus, ToolInvocationId};

use super::{Connection, OptionalExtension, StoreError, params, storage};
use crate::observation::code_mode::{CodeModeChild, CodeModeChildState, CodeModeObservation};
use crate::sqlite::statements::FixedStatements as _;

pub(super) fn children(
    connection: &Connection,
    message: &MessageId,
    block: ContentBlockIndex,
    ledger: u64,
    through: u64,
    offset: usize,
    limit: usize,
) -> Result<(CodeModeObservation, Starts), StoreError> {
    let sql_error = |error: rusqlite::Error| crate::sqlite::sqlite_error(&error, error.to_string());
    let mut statement = connection
        .prepare_cached(
            "WITH facts AS (SELECT e.wire_sequence, e.wire_conversation_id, e.event_id, e.attempt_num, e.attempt_id, e.turn_num, e.turn_id, e.event_timestamp, e.event_json, p.child_seq AS seq
             FROM programmatic_events p
             CROSS JOIN entries e INDEXED BY entries_wire
               ON e.conversation_id=p.conversation_id AND e.wire_sequence=p.wire_sequence
             WHERE p.conversation_id=rustx_conversation_row()
               AND p.parent_message_id=?1 AND p.parent_block_index=?2
               AND p.wire_sequence<=?3
               AND p.fact_kind IN ('prepared','started','completed','settlement_control_failed')
         ), page AS (SELECT DISTINCT seq FROM facts
         ORDER BY seq LIMIT ?4 OFFSET ?5)
         SELECT wire_sequence, wire_conversation_id, event_id, attempt_num, attempt_id, turn_num, turn_id, event_timestamp, event_json, NULL
         FROM facts WHERE seq IN page
         UNION ALL SELECT NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, COUNT(DISTINCT seq) FROM facts
         ORDER BY wire_sequence",
        )
        .map_err(sql_error)?;
    let conv_key: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
        .map_err(sql_error)?;
    let mut rows = statement
        .query(params![
            message.as_str(),
            block.get(),
            through,
            limit,
            offset
        ])
        .map_err(sql_error)?;
    let mut children = Vec::new();
    let mut starts = Starts::new();
    let mut total = 0;
    while let Some(row) = rows.next().map_err(sql_error)? {
        let Some(_) = row.get::<_, Option<String>>(8).map_err(sql_error)? else {
            total = row.get(9).map_err(sql_error)?;
            continue;
        };
        let envelope = crate::sqlite::event_envelope::decode_row(row, 0, &conv_key)?;
        apply_child_fact(&mut children, &mut starts, envelope, message, block)?;
    }
    let control_failure = connection.query_row_cached(
        "SELECT json_extract(e.event_json,'$.reason') FROM programmatic_controls pc
         CROSS JOIN entries e INDEXED BY entries_wire
           ON e.conversation_id=pc.conversation_id AND e.wire_sequence=pc.wire_sequence
         WHERE pc.conversation_id=rustx_conversation_row()
           AND pc.ledger=?1 AND pc.block_index=?2 AND pc.wire_sequence<=?3
         ORDER BY pc.wire_sequence DESC LIMIT 1",
        params![ledger, block.get(), through], |row| row.get::<_, String>(0),
    ).optional().map_err(sql_error)?.map(|reason| preview(&reason));
    Ok((
        CodeModeObservation {
            total,
            children,
            control_failure,
        },
        starts,
    ))
}

pub(in crate::sqlite) type WindowStarts = BTreeMap<(u64, u32), Starts>;

pub(in crate::sqlite) type Starts = BTreeMap<u32, DateTime<Utc>>;

pub(in crate::sqlite) fn summarize(view: &mut CodeModeObservation) {
    for child in &mut view.children {
        if let Some(display) = &mut child.display {
            display.tool_icons.clear();
            display.source_icons.clear();
        }
    }
}

fn apply_child_fact(
    children: &mut Vec<CodeModeChild>,
    starts: &mut Starts,
    envelope: RuntimeEventEnvelope,
    message: &MessageId,
    block: ContentBlockIndex,
) -> Result<(), StoreError> {
    let RuntimeEvent::NativeToolInvocation {
        invocation_id:
            ToolInvocationId::Programmatic {
                attempt_id,
                parent,
                child_sequence,
            },
        tool_id,
        fact,
        ..
    } = envelope.event
    else {
        return Err(storage("invalid Code Mode child identity"));
    };
    if envelope.attempt_id.as_ref() != Some(&attempt_id)
        || &parent.assistant_message_id != message
        || parent.block_index != block
        || child_sequence == 0
    {
        return Err(storage("invalid Code Mode child owner"));
    }
    let at = envelope.timestamp;
    let index = match children.binary_search_by_key(&child_sequence, |child| child.sequence) {
        Ok(index) => {
            update_child(&mut children[index], starts, fact, at);
            return Ok(());
        }
        Err(index) => index,
    };
    if let NativeInvocationFact::Prepared {
        tool_name,
        arguments,
        mut display,
        ..
    } = fact
    {
        if let Some(display) = &mut display {
            display.source = preview(&display.source);
        }
        children.insert(
            index,
            CodeModeChild {
                sequence: child_sequence,
                tool_id,
                arguments,
                result: None,
                name: preview(&tool_name),
                display,
                state: CodeModeChildState::Prepared,
                duration_ms: None,
            },
        );
    } else if let NativeInvocationFact::Completed {
        result,
        status:
            status @ ToolExecutionStatus::Cancelled {
                phase: rustx_transcript::tools::types::ToolCancellationPhase::BeforeStart,
                ..
            },
    } = fact
    {
        children.insert(
            index,
            CodeModeChild {
                sequence: child_sequence,
                name: preview(tool_id.as_str()),
                tool_id,
                arguments: None,
                result,
                display: None,
                state: CodeModeChildState::Settled { status },
                duration_ms: None,
            },
        );
    }
    Ok(())
}

fn update_child(
    child: &mut CodeModeChild,
    starts: &mut Starts,
    fact: NativeInvocationFact,
    at: DateTime<Utc>,
) {
    match (&child.state, fact) {
        (CodeModeChildState::Prepared, NativeInvocationFact::Started) => {
            starts.insert(child.sequence, at);
            child.state = CodeModeChildState::Running;
        }
        (
            CodeModeChildState::Prepared | CodeModeChildState::Running,
            NativeInvocationFact::Completed { status, result },
        ) => {
            child.result = result;
            child.duration_ms = starts
                .remove(&child.sequence)
                .and_then(|start| u32::try_from((at - start).num_milliseconds()).ok());
            child.state = CodeModeChildState::Settled {
                status: status_preview(status),
            };
        }
        (
            _,
            NativeInvocationFact::Lifecycle {
                fact: InvocationFact::SettlementControlFailed { reason },
            },
        ) => {
            starts.remove(&child.sequence);
            child.state = CodeModeChildState::ControlFailed {
                reason: preview(&reason),
            };
        }
        _ => {}
    }
}

pub(in crate::sqlite) fn preview(text: &str) -> String {
    super::name_preview(text).to_owned()
}

fn status_preview(status: ToolExecutionStatus) -> ToolExecutionStatus {
    match status {
        ToolExecutionStatus::Failed { error } => ToolExecutionStatus::Failed {
            error: preview(&error),
        },
        ToolExecutionStatus::Denied { reason } => ToolExecutionStatus::Denied {
            reason: preview(&reason),
        },
        ToolExecutionStatus::OutcomeUnknown { detail } => ToolExecutionStatus::OutcomeUnknown {
            detail: preview(&detail),
        },
        other => other,
    }
}

pub(in crate::sqlite) fn advance(
    view: &mut CodeModeObservation,
    starts: &mut Starts,
    event: &RuntimeEventEnvelope,
    parent: &rustx_transcript::message::types::ToolCallOccurrenceRef,
    sequence: u32,
    fact: &NativeInvocationFact,
) -> Result<bool, StoreError> {
    use crate::observation::code_mode::PAGE_SIZE;
    if matches!(fact, NativeInvocationFact::Progress { .. })
        || matches!(fact, NativeInvocationFact::Lifecycle {fact} if !matches!(fact, InvocationFact::SettlementControlFailed {..}))
    {
        return Ok(true);
    }
    let before = view.children.len();
    // A byte-limited page may have shed children that would fit after a later update.
    if before < view.total.min(PAGE_SIZE) {
        return Ok(false);
    }
    apply_child_fact(
        &mut view.children,
        starts,
        event.clone(),
        &parent.assistant_message_id,
        parent.block_index,
    )?;
    if view.children.len() > before {
        view.total += 1;
        if view.children.len() > PAGE_SIZE
            && let Some(last) = view.children.pop()
        {
            starts.remove(&last.sequence);
        }
        summarize(view);
    } else if !view.children.iter().any(|child| child.sequence == sequence) && view.total == before
    {
        return Ok(false);
    }
    Ok(true)
}

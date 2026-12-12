use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use rustx_types::events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_types::message::types::ContentBlockIndex;
use rustx_types::runtime::identity::MessageId;
use rustx_types::tools::invocation::{
    InvocationFact, NativeInvocationFact, PROGRAMMATIC_CALL_BUDGET,
};
use rustx_types::tools::types::{ToolExecutionStatus, ToolInvocationId};

use super::{Connection, ConversationStoreError, OptionalExtension, params, storage};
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
) -> Result<CodeModeObservation, ConversationStoreError> {
    const MAX_FACTS: usize = PROGRAMMATIC_CALL_BUDGET as usize * 4;
    let sql_error = |error: rusqlite::Error| crate::sqlite::sqlite_error(&error, error.to_string());
    let mut statement = connection
        .prepare_cached(
            "SELECT event_json FROM entries INDEXED BY entries_journal_programmatic_parent_idx
         WHERE conversation_id=rustx_conversation_row() AND event_kind='native_tool_invocation'
           AND json_extract(event_json,'$.event.invocation_id.caller')='programmatic'
           AND json_extract(event_json,'$.event.invocation_id.parent.assistant_message_id')=?1
           AND json_extract(event_json,'$.event.invocation_id.parent.block_index')=?2
           AND wire_sequence<=?3
           AND (json_extract(event_json,'$.event.fact.type') IN ('prepared','started','completed')
               OR json_extract(event_json,'$.event.fact.fact.type')='settlement_control_failed')
         ORDER BY wire_sequence LIMIT ?4",
        )
        .map_err(sql_error)?;
    let mut rows = statement
        .query(params![
            message.as_str(),
            block.get(),
            through,
            MAX_FACTS + 1
        ])
        .map_err(sql_error)?;
    let mut children = BTreeMap::new();
    let mut fact_count = 0;
    while let Some(row) = rows.next().map_err(sql_error)? {
        fact_count += 1;
        if fact_count > MAX_FACTS {
            return Err(storage("too many Code Mode lifecycle facts"));
        }
        let json: String = row.get(0).map_err(sql_error)?;
        let envelope = crate::sqlite::decode(&json, "Code Mode child fact")?;
        apply_child_fact(&mut children, envelope, message, block)?;
    }
    let control_failure = connection.query_row_cached(
        "SELECT json_extract(event_json,'$.event.reason') FROM entries INDEXED BY entries_journal_programmatic_control_idx
         WHERE conversation_id=rustx_conversation_row() AND event_kind='tool_execution_settlement_control_failed'
           AND observation_tool_ledger=?1 AND observation_tool_block=?2 AND wire_sequence<=?3
         ORDER BY wire_sequence DESC LIMIT 1",
        params![ledger, block.get(), through], |row| row.get::<_, String>(0),
    ).optional().map_err(sql_error)?.map(|reason| preview(&reason));
    Ok(CodeModeObservation {
        total: children.len(),
        children: children
            .into_values()
            .skip(offset)
            .take(limit)
            .map(|(child, _)| child)
            .collect(),
        control_failure,
    })
}

fn apply_child_fact(
    children: &mut BTreeMap<u32, (CodeModeChild, Option<DateTime<Utc>>)>,
    envelope: RuntimeEventEnvelope,
    message: &MessageId,
    block: ContentBlockIndex,
) -> Result<(), ConversationStoreError> {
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
        || !(1..=PROGRAMMATIC_CALL_BUDGET).contains(&child_sequence)
    {
        return Err(storage("invalid Code Mode child owner"));
    }
    let at = envelope.timestamp;
    if let NativeInvocationFact::Prepared {
        tool_name,
        mut display,
        ..
    } = fact
    {
        if let Some(display) = &mut display {
            display.source = preview(&display.source);
        }
        children.entry(child_sequence).or_insert((
            CodeModeChild {
                sequence: child_sequence,
                name: preview(&tool_name),
                display,
                state: CodeModeChildState::Prepared,
                duration_ms: None,
            },
            None,
        ));
    } else if let Some((child, started)) = children.get_mut(&child_sequence) {
        match (&child.state, fact) {
            (CodeModeChildState::Prepared, NativeInvocationFact::Started) => {
                *started = Some(at);
                child.state = CodeModeChildState::Running;
            }
            (
                CodeModeChildState::Prepared | CodeModeChildState::Running,
                NativeInvocationFact::Completed { status },
            ) => {
                child.duration_ms =
                    started.and_then(|start| u32::try_from((at - start).num_milliseconds()).ok());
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
                child.state = CodeModeChildState::ControlFailed {
                    reason: preview(&reason),
                };
            }
            _ => {}
        }
    } else if let NativeInvocationFact::Completed {
        status:
            status @ ToolExecutionStatus::Cancelled {
                phase: rustx_types::tools::types::ToolCancellationPhase::BeforeStart,
                ..
            },
    } = fact
    {
        children.insert(
            child_sequence,
            (
                CodeModeChild {
                    sequence: child_sequence,
                    name: preview(tool_id.as_str()),
                    display: None,
                    state: CodeModeChildState::Settled { status },
                    duration_ms: None,
                },
                None,
            ),
        );
    }
    Ok(())
}

fn preview(text: &str) -> String {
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

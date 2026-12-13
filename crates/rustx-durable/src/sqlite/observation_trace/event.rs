//! Borrowed original-event capture, independent of optional body/summary layouts.
use super::{
    Connection, ConversationStoreError, OptionalExtension, TraceAdoptionClass, TraceBootstrapFact,
    TraceFactData, TraceFactHeader, TraceFactKind, TraceFieldKind, TraceFieldSource,
    TraceTerminalClass, TraceTerminalHeader, params, storage, value_source,
};
use crate::observation::trace::{TraceLocation, TracePreview, TraceToolOutcome};
use crate::sqlite::statements::FixedStatements;
use rustx_types::events::types::{RuntimeEvent as E, RuntimeEventEnvelope};
use rustx_types::runtime::types::CancellationReason as R;
use rustx_types::tools::types::ToolExecutionStatus as Status;

fn find(
    connection: &Connection,
    sql: &'static str,
    args: impl rusqlite::Params,
) -> Result<Option<u64>, ConversationStoreError> {
    connection
        .prepare_cached(sql)
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        .query_row(args, |row| row.get(0))
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))
}
fn attempt_start(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    pending: bool,
) -> Result<Option<u64>, ConversationStoreError> {
    let Some(attempt) = &event.attempt_id else {
        return Ok(None);
    };
    if pending && matches!(event.event, E::AttemptStarted { .. }) {
        return Ok(Some(event.sequence));
    }
    find(
        connection,
        concat!(
            "SELECT wire_sequence FROM entries INDEXED BY entries_journal_attempt_kind_idx WHERE conversation_id=rustx_conversation_row() AND attempt_key = ",
            crate::sqlite::event_owner_key::attempt_parameter!("?1"),
            " AND event_kind_key=x'0002' AND wire_sequence<=?2 ORDER BY wire_sequence DESC LIMIT 1"
        ),
        params![attempt.as_str(), event.sequence],
    )
}
fn step_start(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    pending: bool,
) -> Result<Option<u64>, ConversationStoreError> {
    let (Some(attempt), Some(step)) = (&event.attempt_id, &event.turn_id) else {
        return Ok(None);
    };
    if pending && matches!(event.event, E::TurnStarted) {
        return Ok(Some(event.sequence));
    }
    find(
        connection,
        concat!(
            "SELECT wire_sequence FROM entries INDEXED BY entries_journal_step_kind_idx WHERE conversation_id=rustx_conversation_row() AND attempt_key = ",
            crate::sqlite::event_owner_key::attempt_parameter!("?1"),
            " AND turn_key = (",
            crate::sqlite::event_owner_key::turn!("?2"),
            ") AND event_kind='turn_started' AND wire_sequence<=?3 ORDER BY wire_sequence DESC LIMIT 1"
        ),
        params![attempt.as_str(), step.as_str(), event.sequence],
    )
}
fn location_attempt_source(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    pending: bool,
) -> Result<Option<u64>, ConversationStoreError> {
    let Some(attempt) = &event.attempt_id else {
        return Ok(None);
    };
    let started = attempt_start(connection, event, pending)?;
    // Native diagnostic requests may exist without a distinct AttemptStarted.
    // Their actual J envelope owns the same original field; it does not prove
    // that an AttemptStarted fact occurred. Keep the earliest real selector.
    let request = find(
        connection,
        concat!(
            "SELECT wire_sequence FROM entries INDEXED BY entries_journal_attempt_kind_idx WHERE conversation_id=rustx_conversation_row() AND attempt_key = ",
            crate::sqlite::event_owner_key::attempt_parameter!("?1"),
            " AND event_kind_key=x'0004' AND wire_sequence<=?2 ORDER BY wire_sequence LIMIT 1"
        ),
        params![attempt.as_str(), event.sequence],
    )?;
    let request = request.or_else(|| {
        (pending && matches!(event.event, E::ModelRequestStarted { .. })).then_some(event.sequence)
    });
    Ok(started.into_iter().chain(request).min())
}
fn location_step_source(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    pending: bool,
) -> Result<Option<u64>, ConversationStoreError> {
    let (Some(attempt), Some(step)) = (&event.attempt_id, &event.turn_id) else {
        return Ok(None);
    };
    let started = step_start(connection, event, pending)?;
    let request = find(
        connection,
        concat!(
            "SELECT wire_sequence FROM entries INDEXED BY entries_journal_step_kind_idx WHERE conversation_id=rustx_conversation_row() AND attempt_key = ",
            crate::sqlite::event_owner_key::attempt_parameter!("?1"),
            " AND turn_key = (",
            crate::sqlite::event_owner_key::turn!("?2"),
            ") AND event_kind='model_request_started' AND wire_sequence<=?3 ORDER BY wire_sequence LIMIT 1"
        ),
        params![attempt.as_str(), step.as_str(), event.sequence],
    )?;
    let request = request.or_else(|| {
        (pending && matches!(event.event, E::ModelRequestStarted { .. })).then_some(event.sequence)
    });
    Ok(started.into_iter().chain(request).min())
}
fn location(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    pending: bool,
) -> Result<TraceLocation, ConversationStoreError> {
    let attempt_id = event
        .attempt_id
        .as_ref()
        .filter(|id| id.as_str().len() <= 512)
        .cloned();
    let attempt_id_source = if attempt_id.is_none() {
        event
            .attempt_id
            .as_ref()
            .map(|id| {
                let start = location_attempt_source(connection, event, pending)?
                    .ok_or_else(|| storage("original Trace Attempt field source unavailable"))?;
                super::super::observation_identity::journal(start, id)
            })
            .transpose()?
    } else {
        None
    };
    let step_id = event
        .turn_id
        .as_ref()
        .filter(|id| id.as_str().len() <= 512)
        .cloned();
    let step_id_source = if step_id.is_none() {
        event
            .turn_id
            .as_ref()
            .map(|id| {
                let start = location_step_source(connection, event, pending)?
                    .ok_or_else(|| storage("original Trace Step field source unavailable"))?;
                value_source(
                    TraceFieldKind::StepId,
                    start,
                    vec!["turn_id".into()],
                    &id.as_str(),
                )
            })
            .transpose()?
    } else {
        None
    };
    Ok(TraceLocation {
        attempt_id,
        attempt_id_source,
        step_id,
        step_id_source,
    })
}
fn alias(
    fields: &mut Vec<TraceFieldSource>,
    event: &RuntimeEventEnvelope,
    kind: TraceFieldKind,
    name: &str,
    value: &str,
) -> Result<(), ConversationStoreError> {
    if value.len() > 512 {
        fields.push(value_source(
            kind,
            event.sequence,
            vec!["event".into(), name.into()],
            &value,
        )?);
    }
    Ok(())
}
fn terminal(class: TraceTerminalClass) -> TraceTerminalHeader {
    TraceTerminalHeader {
        class,
        tool_outcome: None,
        detail: None,
        failure_kind: None,
        usage: None,
        generation: None,
    }
}
fn cancel_detail(status: &Status) -> Option<String> {
    let Status::Cancelled { reason, phase } = status else {
        return None;
    };
    let label = match reason {
        R::UserRequested => "cancelled by user request",
        R::RuntimeShutdown => "cancelled by runtime shutdown",
        R::ParentCancelled => "cancelled because its parent was cancelled",
        R::SubagentExecutionDeadlineExceeded => "cancelled by the Subagent execution deadline",
    };
    let phase = match phase {
        rustx_types::tools::types::ToolCancellationPhase::BeforeStart => "before execution started",
        rustx_types::tools::types::ToolCancellationPhase::DuringExecution => {
            "proven stopped after start"
        }
    };
    Some(format!("{label} ({phase})"))
}
fn status(status: &Status) -> (TraceTerminalClass, TraceToolOutcome, Option<TracePreview>) {
    let (class, outcome, text) = match status {
        Status::Success => (
            TraceTerminalClass::Completed,
            TraceToolOutcome::Success,
            None,
        ),
        Status::Failed { error } => (
            TraceTerminalClass::Failed,
            TraceToolOutcome::Failed,
            Some(error.as_str()),
        ),
        Status::Denied { reason } => (
            TraceTerminalClass::Denied,
            TraceToolOutcome::Denied,
            Some(reason.as_str()),
        ),
        Status::Cancelled { .. } => {
            // The closed cancellation labels are finite; this helper never
            // formats a free-form original result or diagnostic.
            let text = cancel_detail(status);
            return (
                TraceTerminalClass::Cancelled,
                TraceToolOutcome::Cancelled,
                text.as_deref().map(TracePreview::of),
            );
        }
        Status::TimedOut => (
            TraceTerminalClass::TimedOut,
            TraceToolOutcome::TimedOut,
            None,
        ),
        Status::OutcomeUnknown { detail } => (
            TraceTerminalClass::OutcomeUnknown,
            TraceToolOutcome::OutcomeUnknown,
            Some(detail.as_str()),
        ),
    };
    (class, outcome, text.map(TracePreview::of))
}
fn position(
    connection: &Connection,
    id: &rustx_types::runtime::identity::MessageId,
) -> Result<Option<u64>, ConversationStoreError> {
    find(
        connection,
        "SELECT message_ordinal FROM conversation_entries WHERE message_id=?1",
        [id.as_str()],
    )
}
#[allow(clippy::too_many_lines)] // Closed dispatch of native lifecycle ownership.
fn terminal_owner(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
) -> Result<Option<u64>, ConversationStoreError> {
    let before = event.sequence;
    match &event.event {
        E::HookRunSettled { run, .. } => {
            let started = format!("hook:{}:hook_run_started", run.run_id);
            Ok(find(
                connection,
                "SELECT wire_sequence FROM conversation_entries WHERE event_id=?1 AND wire_sequence<?2",
                params![started, before],
            )?
            .or(Some(before)))
        }
        E::ToolExecutionStarted { .. } => {
            Ok(tool_request_owner(connection, event)?.or(Some(before)))
        }
        E::AttemptCompleted { .. }
        | E::AttemptFailed { .. }
        | E::AttemptCancelled { .. }
        | E::AttemptTimedOut { .. }
        | E::AttemptLimitExceeded { .. } => attempt_start(connection, event, false),
        E::TurnCompleted => step_start(connection, event, false),
        E::ModelRequestCompleted { request_id, .. } | E::ModelRequestFailed { request_id, .. } => {
            find(
                connection,
                "SELECT wire_sequence FROM entries INDEXED BY entries_journal_request_id_kind_idx WHERE conversation_id=rustx_conversation_row() AND event_request_id=?1 AND event_kind='model_request_started' AND wire_sequence<?2 ORDER BY wire_sequence DESC LIMIT 1",
                params![request_id.as_str(), before],
            )
        }
        E::ToolExecutionCompleted {
            tool_call_id,
            tool_id,
            ..
        }
        | E::ToolExecutionFailed {
            tool_call_id,
            tool_id,
            ..
        } => {
            if let Some(request) = tool_request_owner(connection, event)? {
                return Ok(Some(request));
            }
            if let Some(occurrence) = &event.tool_occurrence {
                find(
                    connection,
                    "SELECT wire_sequence FROM entries INDEXED BY entries_journal_observation_tool_lifecycle_idx WHERE conversation_id=rustx_conversation_row() AND observation_tool_ledger=?1 AND observation_tool_block=?2 AND observation_tool_phase=1 AND observation_kind='tool_execution_started' AND wire_sequence<?3 ORDER BY wire_sequence DESC LIMIT 1",
                    params![
                        occurrence.ledger_position,
                        occurrence.block_index.get(),
                        before
                    ],
                )
            } else {
                find(
                    connection,
                    concat!(
                        "SELECT wire_sequence FROM entries INDEXED BY entries_journal_tool_call_scope_kind_idx WHERE conversation_id=rustx_conversation_row() AND event_tool_call_id=?1 AND attempt_key IS ",
                        crate::sqlite::event_owner_key::attempt_parameter!("?2"),
                        " AND turn_key IS (",
                        crate::sqlite::event_owner_key::turn!("?3"),
                        ") AND event_kind_key=x'000a' AND json_extract(event_json,'$.event.tool_id')=?4 AND wire_sequence<?5 ORDER BY wire_sequence DESC LIMIT 1"
                    ),
                    params![
                        tool_call_id.as_str(),
                        event
                            .attempt_id
                            .as_ref()
                            .map(rustx_types::runtime::identity::AttemptId::as_str),
                        event
                            .turn_id
                            .as_ref()
                            .map(rustx_types::runtime::identity::TurnId::as_str),
                        tool_id.as_str(),
                        before
                    ],
                )
            }
        }
        E::ToolMessageCommitted { .. } => {
            if let Some(request) = tool_request_owner(connection, event)? {
                return Ok(Some(request));
            }
            event.tool_occurrence.as_ref().map(|occurrence|find(connection,"SELECT wire_sequence FROM entries INDEXED BY entries_journal_observation_tool_lifecycle_idx WHERE conversation_id=rustx_conversation_row() AND observation_tool_ledger=?1 AND observation_tool_block=?2 AND observation_tool_phase=1 AND observation_kind='tool_execution_started' AND wire_sequence<?3 ORDER BY wire_sequence DESC LIMIT 1",params![occurrence.ledger_position,occurrence.block_index.get(),before])).transpose().map(Option::flatten)
        }
        E::CompactionCompleted { operation_id, .. }
        | E::CompactionFailed { operation_id, .. }
        | E::CompactionCancelled { operation_id }
        | E::CompactionSkipped { operation_id } => {
            compaction_start(connection, operation_id, before)
        }
        E::CompactionOperationUpdated { status } => {
            compaction_start(connection, &status.operation_id, before)
        }
        E::BackgroundTerminalPublished { execution_id, .. } => find(
            connection,
            "SELECT wire_sequence FROM entries INDEXED BY entries_journal_execution_id_kind_idx WHERE conversation_id=rustx_conversation_row() AND event_execution_id=?1 AND event_kind='background_execution_committed' AND wire_sequence<?2 ORDER BY wire_sequence DESC LIMIT 1",
            params![execution_id.as_str(), before],
        ),
        E::SubagentTerminalPublished { subagent_id, .. }
        | E::SubagentTerminalSettled { subagent_id, .. } => find(
            connection,
            "SELECT wire_sequence FROM entries INDEXED BY entries_journal_subagent_id_kind_idx WHERE conversation_id=rustx_conversation_row() AND event_subagent_id=?1 AND event_kind='subagent_ownership_committed' AND wire_sequence<?2 ORDER BY wire_sequence DESC LIMIT 1",
            params![subagent_id.as_str(), before],
        ),
        E::WorkflowCompleted { run_id, .. }
        | E::WorkflowFailed { run_id, .. }
        | E::WorkflowCancelled { run_id, .. } => {
            let (kind, identity) = match &run_id.origin {
                rustx_types::runtime::workflow::WorkflowRunOrigin::Tool { attempt_id } => {
                    ("tool", attempt_id.as_str())
                }
                rustx_types::runtime::workflow::WorkflowRunOrigin::Scheduled { start_id } => {
                    ("scheduled", start_id.as_str())
                }
            };
            find(
                connection,
                "SELECT wire_sequence FROM entries INDEXED BY entries_journal_workflow_coordinates_idx WHERE conversation_id=rustx_conversation_row() AND json_extract(event_json,'$.event.run_id.conversation_id')=?1 AND json_extract(event_json,'$.event.run_id.origin.type')=?2 AND coalesce(json_extract(event_json,'$.event.run_id.origin.attempt_id'),json_extract(event_json,'$.event.run_id.origin.start_id'))=?3 AND json_extract(event_json,'$.event.run_id.invocation')=?4 AND event_kind='workflow_started' AND wire_sequence<?5 ORDER BY wire_sequence DESC LIMIT 1",
                params![
                    run_id.conversation_id.as_str(),
                    kind,
                    identity,
                    run_id.invocation,
                    before
                ],
            )
        }
        E::InteractionSettled { interaction_id, .. } => find(
            connection,
            "SELECT wire_sequence FROM entries INDEXED BY entries_journal_interaction_id_kind_idx WHERE conversation_id=rustx_conversation_row() AND event_interaction_id=?1 AND event_kind='interaction_requested' AND wire_sequence<?2 ORDER BY wire_sequence DESC LIMIT 1",
            params![interaction_id.as_str(), before],
        ),
        _ => Ok(Some(before)),
    }
}
fn compaction_start(
    connection: &Connection,
    operation: &rustx_types::runtime::identity::CompactionOperationId,
    before: u64,
) -> Result<Option<u64>, ConversationStoreError> {
    find(
        connection,
        "SELECT wire_sequence FROM entries INDEXED BY entries_journal_compaction_operation_kind_idx WHERE conversation_id=rustx_conversation_row() AND event_operation_id=?1 AND event_kind='compaction_started' AND wire_sequence<?2 ORDER BY wire_sequence DESC LIMIT 1",
        params![operation.as_str(), before],
    )
}
/// A request owns its review, execution and result phases. Independently
/// recorded executions retain their own original start as lifecycle owner.
pub fn tool_request_owner(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
) -> Result<Option<u64>, ConversationStoreError> {
    let Some(occurrence) = &event.tool_occurrence else {
        return Ok(None);
    };
    find(
        connection,
        "SELECT wire_sequence FROM entries INDEXED BY entries_journal_observation_tool_lifecycle_idx WHERE conversation_id=rustx_conversation_row() AND observation_tool_ledger=?1 AND observation_tool_block=?2 AND observation_tool_phase=1 AND observation_kind='tool_call_requested' AND wire_sequence<?3 ORDER BY wire_sequence DESC LIMIT 1",
        params![
            occurrence.ledger_position,
            occurrence.block_index.get(),
            event.sequence
        ],
    )
}
fn adoption(
    connection: &Connection,
    ids: &[rustx_types::runtime::identity::MessageId],
) -> Result<TraceFactData, ConversationStoreError> {
    let mut first = Vec::with_capacity(ids.len().min(8));
    let mut human = true;
    let mut sender = None;
    let mut unanimous = true;
    for id in ids {
        let position =
            position(connection, id)?.ok_or_else(|| storage("original adopted C absent"))?;
        if first.len() < 8 {
            first.push(position);
        }
        let message = super::super::canonical::ledger::load_message(connection, id)?;
        let super::super::MessageBlock::User(message) = message else {
            return Err(storage("adoption references a non-user message"));
        };
        human &= message.kind == rustx_types::message::types::InboundKind::Message
            && matches!(
                message.source,
                rustx_types::message::types::UserSource::Human
            );
        if let rustx_types::message::types::UserSource::Agent { agent_id } = message.source {
            if let Some(previous) = &sender {
                unanimous &= previous == &agent_id;
            } else {
                sender = Some(agent_id);
            }
        } else {
            unanimous = false;
        }
    }
    Ok(TraceFactData::Adoption {
        total: ids.len() as u64,
        first_ledger_positions: first,
        classification: if human {
            TraceAdoptionClass::Human
        } else {
            TraceAdoptionClass::Context
        },
        unanimous_agent: unanimous.then_some(sender).flatten(),
    })
}
#[allow(clippy::too_many_lines)] // Keep the closed mapping from Journal events to Trace facts together.
fn core_data(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    fields: &mut Vec<TraceFieldSource>,
) -> Result<TraceFactData, ConversationStoreError> {
    match &event.event {
        E::AttemptStarted { .. } => Ok(TraceFactData::AttemptStart),
        E::TurnStarted => Ok(TraceFactData::StepStart),
        E::InboundTurnAdopted { message_ids } => adoption(connection, message_ids),
        E::ModelRequestStarted { request_id, .. } => {
            alias(
                fields,
                event,
                TraceFieldKind::RequestId,
                "request_id",
                request_id.as_str(),
            )?;
            let frozen: Option<(u32, String)> = connection.query_row_cached(
                "SELECT content->>'$.snapshot.identity.retry_number', content->>'$.snapshot.provisional_message_id'
                   FROM request_documents WHERE scope=(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind='request' AND key=?2 AND wire_sequence=?3",
                params![event.conversation_id.as_str(), request_id.as_str(), event.sequence],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional().map_err(|error| super::super::sqlite_error(&error, error.to_string()))?;
            let (retry_number, assistant_message_id) = if let Some((retry, message)) = frozen {
                let message = if message.len() <= 512 {
                    Some(rustx_types::runtime::identity::MessageId::new(message))
                } else {
                    fields.push(TraceFieldSource::Value {
                        field: TraceFieldKind::ProvisionalMessageId,
                        domain: format!(
                            "trace.records.{}.detail.request.assistant_message_id",
                            event.sequence
                        ),
                        item_offset: 0,
                        path: Vec::new(),
                        encoded_bytes: super::super::observation_request_summary::serialized_bytes(
                            &message,
                        )?,
                    });
                    None
                };
                (Some(retry), message)
            } else {
                (None, None)
            };
            Ok(TraceFactData::RequestStart {
                start_sequence: event.sequence,
                retry_number,
                request_id: (request_id.as_str().len() <= 512).then(|| request_id.clone()),
                assistant_message_id,
            })
        }
        E::AssistantMessageCommitted { message_id, .. } => {
            alias(
                fields,
                event,
                TraceFieldKind::MessageId,
                "message_id",
                message_id.as_str(),
            )?;
            Ok(TraceFactData::AssistantCommit {
                ledger_position: position(connection, message_id)?
                    .ok_or_else(|| storage("native Assistant C absent"))?,
            })
        }
        E::ToolCallRequested {
            tool_call_id,
            tool_id,
        }
        | E::ToolExecutionStarted {
            tool_call_id,
            tool_id,
        } => {
            alias(
                fields,
                event,
                TraceFieldKind::CallId,
                "tool_call_id",
                tool_call_id.as_str(),
            )?;
            alias(
                fields,
                event,
                TraceFieldKind::ToolId,
                "tool_id",
                tool_id.as_str(),
            )?;
            let occurrence = event.tool_occurrence.clone();
            let call_id = (tool_call_id.as_str().len() <= 512).then(|| tool_call_id.clone());
            let tool_id = (tool_id.as_str().len() <= 512).then(|| tool_id.clone());
            Ok(if matches!(event.event, E::ToolCallRequested { .. }) {
                TraceFactData::ToolRequest {
                    occurrence,
                    call_id,
                    tool_id,
                }
            } else {
                TraceFactData::ToolStart {
                    occurrence,
                    call_id,
                    tool_id,
                }
            })
        }
        E::ToolMessageCommitted { message_id, .. } => Ok(TraceFactData::CanonicalToolCommit {
            occurrence: event.tool_occurrence.clone(),
            ledger_position: position(connection, message_id)?
                .ok_or_else(|| storage("native Tool C absent"))?,
        }),
        E::CompactionStarted { operation_id, mode } => {
            alias(
                fields,
                event,
                TraceFieldKind::NativeId,
                "operation_id",
                operation_id.as_str(),
            )?;
            Ok(TraceFactData::CompactionStart {
                native_id: (operation_id.as_str().len() <= 512).then(|| operation_id.to_string()),
                mode: *mode,
            })
        }
        E::CompactionOperationUpdated { status } => Ok(TraceFactData::CompactionStatus {
            status: status.clone(),
        }),
        _ => Err(storage("not a typed native Trace start")),
    }
}
fn actor_data(
    event: &RuntimeEventEnvelope,
    fields: &mut Vec<TraceFieldSource>,
) -> Result<TraceFactData, ConversationStoreError> {
    match &event.event {
        E::ConfigurationApplied { change } => Ok(TraceFactData::Configuration {
            change: change.clone(),
        }),
        E::BackgroundExecutionCommitted {
            execution_id,
            invocation_id,
            ..
        } => {
            let call = invocation_id.canonical_call_id();
            if let Some(call) = call.filter(|id| id.as_str().len() > 512) {
                fields.push(value_source(
                    TraceFieldKind::CallId,
                    event.sequence,
                    vec!["event".into(), "invocation_id".into(), "call_id".into()],
                    &call.as_str(),
                )?);
            }
            Ok(TraceFactData::BackgroundStart {
                native_id: Some(execution_id.to_string()),
                originating_tool_call_id: call.filter(|id| id.as_str().len() <= 512).cloned(),
            })
        }
        E::SubagentOwnershipCommitted {
            subagent_id,
            child_agent_id,
            origin,
            agent,
            ..
        } => {
            alias(
                fields,
                event,
                TraceFieldKind::NativeId,
                "subagent_id",
                subagent_id.as_str(),
            )?;
            Ok(TraceFactData::SubagentStart {
                activation_id: (subagent_id.as_str().len() <= 512).then(|| subagent_id.clone()),
                agent_id: child_agent_id.clone(),
                origin: crate::observation::bounded::bounded_clone(origin, 1024),
                agent_preview: TracePreview::of(agent),
            })
        }
        E::WorkflowStarted {
            run_id,
            tool_call_id,
            ..
        } => {
            if let Some(tool_call_id) = tool_call_id {
                alias(
                    fields,
                    event,
                    TraceFieldKind::CallId,
                    "tool_call_id",
                    tool_call_id.as_str(),
                )?;
            }
            let native_id = rustx_types::observation::bounded::bounded_bytes(run_id, 512)
                .map(|bytes| String::from_utf8(bytes).expect("native JSON UTF8"));
            if native_id.is_none() {
                fields.push(value_source(
                    TraceFieldKind::NativeId,
                    event.sequence,
                    vec!["event".into(), "run_id".into()],
                    run_id,
                )?);
            }
            Ok(TraceFactData::WorkflowStart {
                native_id,
                originating_tool_call_id: tool_call_id
                    .as_ref()
                    .filter(|id| id.as_str().len() <= 512)
                    .cloned(),
            })
        }
        E::InteractionRequested { interaction_id, .. } => {
            alias(
                fields,
                event,
                TraceFieldKind::NativeId,
                "interaction_id",
                interaction_id.as_str(),
            )?;
            Ok(TraceFactData::InteractionStart {
                native_id: (interaction_id.as_str().len() <= 512)
                    .then(|| interaction_id.to_string()),
            })
        }
        _ => Err(storage("not a typed native Trace start")),
    }
}
fn request_tool_data(
    event: &RuntimeEventEnvelope,
    fields: &mut Vec<TraceFieldSource>,
) -> Result<TraceFactData, ConversationStoreError> {
    use TraceTerminalClass as C;
    let ending = match &event.event {
        E::ModelRequestCompleted {
            usage, generation, ..
        } => {
            let mut end = terminal(C::Completed);
            end.usage.clone_from(usage);
            end.generation = *generation;
            end
        }
        E::ModelRequestFailed {
            error,
            usage,
            generation,
            ..
        } => {
            fields.push(value_source(
                TraceFieldKind::Failure,
                event.sequence,
                vec!["event".into(), "error".into()],
                error,
            )?);
            let mut end = terminal(match error.kind {
                rustx_types::model::error::ModelErrorKind::Cancelled => C::Cancelled,
                rustx_types::model::error::ModelErrorKind::Timeout => C::TimedOut,
                _ => C::Failed,
            });
            end.failure_kind = Some(error.kind.clone());
            end.usage.clone_from(usage);
            end.generation = *generation;
            end
        }
        E::ToolExecutionCompleted { result, .. } => {
            fields.push(value_source(
                TraceFieldKind::Result,
                event.sequence,
                vec!["event".into(), "result".into()],
                result,
            )?);
            let (class, outcome, detail) = status(&result.status);
            let mut end = terminal(class);
            end.tool_outcome = Some(outcome);
            end.detail = detail;
            end
        }
        E::ToolExecutionFailed { error, .. } => {
            fields.push(value_source(
                TraceFieldKind::Failure,
                event.sequence,
                vec!["event".into(), "error".into()],
                error,
            )?);
            let mut end = terminal(C::Failed);
            end.tool_outcome = Some(TraceToolOutcome::Failed);
            end.detail = Some(TracePreview::of(error));
            end
        }
        E::WorkflowFailed {
            status: original, ..
        } => {
            let (class, outcome, detail) = status(original);
            let mut end = terminal(class);
            end.tool_outcome = Some(outcome);
            end.detail = detail;
            end
        }
        _ => return Err(storage("not a typed native Trace terminal")),
    };
    Ok(TraceFactData::Terminal(ending))
}
fn terminal_data(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    fields: &mut Vec<TraceFieldSource>,
    execution: Option<&super::super::observation_execution::Captured>,
    pending: bool,
) -> Result<TraceFactData, ConversationStoreError> {
    use TraceTerminalClass as C;
    let ending = match &event.event {
        E::AttemptCompleted { finish_reason, .. } => {
            fields.push(value_source(
                TraceFieldKind::Result,
                event.sequence,
                vec!["event".into(), "finish_reason".into()],
                finish_reason,
            )?);
            terminal(C::Completed)
        }
        E::TurnCompleted | E::WorkflowCompleted { .. } | E::CompactionCompleted { .. } => {
            terminal(C::Completed)
        }
        E::AttemptFailed { .. } => {
            let summary = if pending {
                execution.map(|execution| execution.value.clone())
            } else {
                super::super::observation_execution::summary_at_sequence_prepared(
                    connection,
                    event.sequence,
                    execution,
                )?
            };
            if let Some(summary) = summary
                && summary.failure_readable_end > 0
            {
                fields.push(TraceFieldSource::Value {
                    field: TraceFieldKind::Failure,
                    domain: format!("journal.{}", event.sequence),
                    item_offset: 0,
                    path: vec!["normalized_failure".into()],
                    encoded_bytes: summary.failure_readable_end,
                });
            }
            terminal(C::Failed)
        }
        E::CompactionFailed { error, .. } => {
            fields.push(value_source(
                TraceFieldKind::Failure,
                event.sequence,
                vec!["event".into(), "error".into()],
                error,
            )?);
            terminal(C::Failed)
        }
        E::AttemptCancelled { .. }
        | E::WorkflowCancelled { .. }
        | E::CompactionCancelled { .. } => terminal(C::Cancelled),
        E::CompactionSkipped { .. } => terminal(C::Skipped),
        E::AttemptTimedOut { .. } => terminal(C::TimedOut),
        E::AttemptLimitExceeded { .. } => terminal(C::Limited),
        _ => return Err(storage("not a typed native Trace terminal")),
    };
    Ok(TraceFactData::Terminal(ending))
}
fn foreign_terminal_data(
    event: &RuntimeEventEnvelope,
) -> Result<TraceFactData, ConversationStoreError> {
    use TraceTerminalClass as C;
    let ending = match &event.event {
        E::BackgroundTerminalPublished { state, .. } => {
            use rustx_types::events::types::BackgroundTerminalState as S;
            terminal(match state {
                S::Succeeded => C::Completed,
                S::Failed => C::Failed,
                S::Cancelled => C::Cancelled,
                S::Denied => C::Denied,
                S::TimedOut => C::TimedOut,
                S::OutcomeUnknown => C::OutcomeUnknown,
            })
        }
        E::SubagentTerminalPublished { state, .. } | E::SubagentTerminalSettled { state, .. } => {
            use rustx_types::events::types::SubagentTerminalState as S;
            terminal(match state {
                S::Succeeded => C::Completed,
                S::Failed => C::Failed,
                S::Cancelled => C::Cancelled,
                S::TimedOut => C::TimedOut,
                S::LimitExceeded => C::Limited,
                S::Interrupted => C::Interrupted,
            })
        }
        E::InteractionSettled { settlement, .. } => {
            use rustx_types::events::interaction::InteractionSettlement as S;
            terminal(match settlement {
                S::Approved | S::Reviewed { .. } | S::QuestionnaireSubmitted { .. } => C::Completed,
                S::Denied { .. } | S::QuestionnaireDeclined => C::Denied,
                S::Cancelled { .. } => C::Cancelled,
                S::DeadlineExpired { .. } => C::TimedOut,
            })
        }
        _ => return Err(storage("not a typed native Trace terminal")),
    };
    Ok(TraceFactData::Terminal(ending))
}
fn contribution(
    connection: &Connection,
    sequence: u64,
    message_id: &rustx_types::runtime::identity::MessageId,
    producer: &rustx_types::runtime::identity::ContextContributorIdentity,
    request_id: &rustx_types::runtime::identity::RequestId,
) -> Result<TraceFactData, ConversationStoreError> {
    let already_emitted: bool = connection.query_row_cached(
        "SELECT EXISTS(SELECT 1 FROM conversation_entries WHERE event_message_id=?1 AND event_kind='context_contribution_emitted' AND event_request_id=?2 AND wire_sequence<?3)",
        params![message_id.as_str(), request_id.as_str(), sequence],
        |row| row.get(0),
    ).map_err(|error| storage(error.to_string()))?;
    let ledger_position = if already_emitted {
        None
    } else {
        Some(
            position(connection, message_id)?
                .ok_or_else(|| storage("original emitted Context absent"))?,
        )
    };
    Ok(TraceFactData::ContextContribution {
        ledger_position,
        producer: producer.clone(),
    })
}
fn data(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
    fields: &mut Vec<TraceFieldSource>,
    execution: Option<&super::super::observation_execution::Captured>,
    pending: bool,
) -> Result<TraceFactData, ConversationStoreError> {
    match &event.event {
        E::AttemptStarted { .. }
        | E::TurnStarted
        | E::InboundTurnAdopted { .. }
        | E::ModelRequestStarted { .. }
        | E::AssistantMessageCommitted { .. }
        | E::ToolCallRequested { .. }
        | E::ToolExecutionStarted { .. }
        | E::ToolMessageCommitted { .. }
        | E::CompactionStarted { .. }
        | E::CompactionOperationUpdated { .. } => core_data(connection, event, fields),
        E::BackgroundExecutionCommitted { .. }
        | E::SubagentOwnershipCommitted { .. }
        | E::WorkflowStarted { .. }
        | E::InteractionRequested { .. }
        | E::ConfigurationApplied { .. } => actor_data(event, fields),
        E::ModelRequestCompleted { .. }
        | E::ModelRequestFailed { .. }
        | E::ToolExecutionCompleted { .. }
        | E::ToolExecutionFailed { .. }
        | E::WorkflowFailed { .. } => request_tool_data(event, fields),
        E::BackgroundTerminalPublished { .. }
        | E::SubagentTerminalPublished { .. }
        | E::SubagentTerminalSettled { .. }
        | E::InteractionSettled { .. } => foreign_terminal_data(event),
        E::HookRunStarted { run, input } => {
            fields.push(value_source(
                TraceFieldKind::HookInput,
                event.sequence,
                vec!["event".into(), "input".into()],
                input,
            )?);
            Ok(TraceFactData::Hook {
                run: run.clone(),
                outcome: None,
                disposition: None,
            })
        }
        E::HookRunSettled {
            run,
            outcome,
            disposition,
            evidence,
        } => {
            use rustx_types::hooks::HookEvidence;
            let path = |name: &str| vec!["event".into(), "evidence".into(), name.into()];
            match evidence.as_deref() {
                Some(HookEvidence::Command { stdout, stderr, .. }) => {
                    fields.push(value_source(
                        TraceFieldKind::HookStdout,
                        event.sequence,
                        path("stdout"),
                        stdout,
                    )?);
                    fields.push(value_source(
                        TraceFieldKind::HookStderr,
                        event.sequence,
                        path("stderr"),
                        stderr,
                    )?);
                }
                Some(HookEvidence::McpTool {
                    arguments, reply, ..
                }) => {
                    fields.push(value_source(
                        TraceFieldKind::HookMcpArguments,
                        event.sequence,
                        path("arguments"),
                        arguments,
                    )?);
                    fields.push(value_source(
                        TraceFieldKind::HookMcpReply,
                        event.sequence,
                        path("reply"),
                        reply,
                    )?);
                }
                None => {}
            }
            fields.push(value_source(
                TraceFieldKind::HookOutcome,
                event.sequence,
                vec!["event".into(), "outcome".into()],
                outcome,
            )?);
            Ok(TraceFactData::Hook {
                run: run.clone(),
                outcome: outcome.clone(),
                disposition: Some(*disposition),
            })
        }
        E::ContextContributionEmitted {
            message_id,
            producer,
            request_id,
            ..
        } => contribution(connection, event.sequence, message_id, producer, request_id),
        _ => terminal_data(connection, event, fields, execution, pending),
    }
}
pub fn owner_at(
    connection: &Connection,
    sequence: u64,
) -> Result<Option<u64>, ConversationStoreError> {
    let mut event = super::super::journal::find_event_at_sequence(connection, sequence)?
        .ok_or_else(|| storage("native Trace owner fact unavailable"))?;
    event.tool_occurrence = super::super::observation::tool_occurrence_receipt(connection, &event)?;
    terminal_owner(connection, &event)
}

pub fn header_from_event(
    connection: &Connection,
    mut event: RuntimeEventEnvelope,
) -> Result<TraceFactHeader, ConversationStoreError> {
    if !super::required(&event) {
        return Err(ConversationStoreError::InvalidReference(
            "event is outside the Trace".into(),
        ));
    }
    let kind = TraceFactKind::parse(super::super::observation_event::native_kind(&event.event))
        .ok_or_else(|| storage("unknown native Trace kind"))?;
    event.tool_occurrence = super::super::observation::tool_occurrence_receipt(connection, &event)?;
    let mut fields = Vec::new();
    Ok(TraceFactHeader {
        sequence: event.sequence,
        timestamp: event.timestamp,
        kind,
        owner: event
            .event
            .model_request_owner()
            .map(crate::observation::RequestOwnerKind::from),
        owner_anchor: terminal_owner(connection, &event)?,
        location: location(connection, &event, false)?,
        fact: data(connection, &event, &mut fields, None, false)?,
        bootstrap: bootstrap(connection, &event)?,
        canonical_fields_ready: matches!(event.event, E::AssistantMessageCommitted { .. })
            .then_some(true),
        fields,
    })
}

pub fn tool_status(status: &Status) -> (TraceToolOutcome, Option<TracePreview>) {
    let (_, outcome, detail) = self::status(status);
    (outcome, detail)
}

fn bootstrap(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
) -> Result<Option<TraceBootstrapFact>, ConversationStoreError> {
    Ok(match &event.event {
        E::AttemptCancelled { reason, .. } => {
            Some(TraceBootstrapFact::AttemptCancelled { reason: *reason })
        }
        E::AttemptLimitExceeded { limit, .. } => {
            Some(TraceBootstrapFact::AttemptLimited { limit: *limit })
        }
        E::CompactionFailed { error, .. } => Some(TraceBootstrapFact::CompactionFailed {
            detail: TracePreview::of(error),
        }),
        E::CompactionCompleted { .. } => {
            super::super::observation_occupancy::witness(connection, event)?.map(|reading| {
                TraceBootstrapFact::CompactionCompleted {
                    reading: Box::new(reading),
                }
            })
        }
        E::TurnStarted => {
            let attempt = event
                .attempt_id
                .as_ref()
                .ok_or_else(|| storage("original Turn has no Attempt"))?;
            let number = connection.query_row_cached(
                concat!("SELECT count(*) FROM entries INDEXED BY entries_journal_attempt_kind_idx WHERE conversation_id=rustx_conversation_row() AND attempt_key=",
                    crate::sqlite::event_owner_key::attempt_parameter!("?1"),
                    " AND event_kind_key=x'0003' AND wire_sequence<=?2"),
                params![attempt.as_str(), event.sequence], |row| row.get(0),
            ).map_err(|error| super::super::sqlite_error(&error, error.to_string()))?;
            Some(TraceBootstrapFact::Turn { number })
        }
        _ => None,
    })
}

/// Keep the producing request on the canonical assistant in the settlement transaction.
pub fn producing_request(
    connection: &Connection,
    event: &RuntimeEventEnvelope,
) -> Result<Option<String>, ConversationStoreError> {
    let (E::AssistantMessageCommitted { message_id, .. }, Some(attempt), Some(step)) =
        (&event.event, &event.attempt_id, &event.turn_id)
    else {
        return Ok(None);
    };
    connection.query_row_cached(
        concat!(
            "SELECT CASE WHEN count(*)=1 THEN min(r.key) END FROM entries e INDEXED BY entries_journal_step_kind_idx ",
            "CROSS JOIN documents h ON h.kind='request' AND h.scope_kind='conversation' ",
            "AND h.owner_id=e.conversation_id AND h.family=0 AND h.key_value=e.event_request_id ",
            "CROSS JOIN document_revisions r ON r.document_id=h.id AND r.seq=1 ",
            "AND r.kind='request' AND r.position=e.id AND r.scope=e.conversation_id ",
            "WHERE e.conversation_id=rustx_conversation_row() AND e.attempt_key = ",
            crate::sqlite::event_owner_key::attempt_parameter!("?1"),
            " AND e.turn_key = (", crate::sqlite::event_owner_key::turn!("?2"),
            ") AND e.event_kind='model_request_started' AND e.wire_sequence<?3 ",
            "AND r.content->>'$.snapshot.provisional_message_id'=?4"
        ),
        params![attempt.as_str(), step.as_str(), event.sequence, message_id.as_str()],
        |row| row.get(0),
    ).map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))
}

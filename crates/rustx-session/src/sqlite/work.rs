//! One foreground slot per Conversation. Independently finishing work has a
//! row in the open-task index. Its payload is the position of the immutable
//! intent or result, so output and child launch parameters have one owner.

use super::statements::FixedStatements;
use super::{decode, encode, sqlite_error, storage};
use crate::StoreError as Error;
use crate::work::{
    BackgroundEvidence, CallState, CallTask, OpenWork, PublishedResult, SubagentEvidence, Task,
};
use rusqlite::{Connection, OptionalExtension, params};
use rustx_events::types::{RuntimeEvent as Event, RuntimeEventEnvelope};
use rustx_identity::{AttemptId, MessageId, RequestId};
use rustx_model::snapshot::ModelRequestOwner;
use rustx_transcript::message::types::MessageBlock;
use rustx_transcript::tools::types::{ToolExecutionResult, ToolExecutionStatus};

#[expect(
    clippy::needless_pass_by_value,
    reason = "map_err transfers the SQLite error"
)]
fn sql(error: rusqlite::Error) -> Error {
    sqlite_error(&error, format!("session work: {error}"))
}

fn own(
    db: &Connection,
    kind: &str,
    key: &str,
    sequence: u64,
    resume: Option<&crate::work::ToolResume>,
    status: &str,
) -> Result<(), Error> {
    db.execute_cached(
        "INSERT INTO tasks(conversation_id,kind,task_key,status,record)
         VALUES(rustx_conversation_row(),?1,?2,?4,?3)
         ON CONFLICT(conversation_id,kind,task_key) DO UPDATE SET
            record=CASE WHEN excluded.status='waiting' THEN json_set(tasks.record,'$[0]',?5)
                        ELSE excluded.record END,status=excluded.status",
        params![
            kind,
            key,
            encode(&(sequence, resume), "open task")?,
            status,
            sequence
        ],
    )
    .map_err(sql)?;
    Ok(())
}

fn finish(db: &Connection, kind: &str, key: &str) -> Result<(), Error> {
    db.execute_cached(
        "DELETE FROM tasks WHERE conversation_id=rustx_conversation_row() AND kind=?1 AND task_key=?2",
        params![kind,key],
    ).map_err(sql)?;
    Ok(())
}

pub(super) fn stop_boundary(
    db: &Connection,
) -> Result<Option<rustx_transcript::hooks::StopBoundary>, Error> {
    db.query_row_cached(
        "SELECT stop_boundary FROM conversations WHERE id=rustx_conversation_row()",
        [],
        |row| row.get::<_, Option<String>>(0),
    )
    .map_err(sql)?
    .map(|s| decode(&s, "stop hooks"))
    .transpose()
}

macro_rules! advance {
    ($db:expr,$tail:expr,$through:expr,guard $guard:literal, record $fields:literal, $extra:literal $(, $value:expr)* $(,)?) => {{
        let tail=$tail;
        let written=$db.execute_cached(
            concat!("UPDATE conversations SET event_seq=?1,transcript=?2,trace_total=?3,
            surface_revision=?4,transcript_count=?5,
            turn_ordinal=?6,branch_turn_rank=?7,branch_excluded=?8,branch_rank_start=?9,
            record=json_set(record,", $fields, ") ",$extra," WHERE id=?10",$guard),
            params![$through,tail.transcript,tail.trace_total,tail.surface_revision,tail.transcript_count,
                    tail.turn_ordinal,tail.branch_turn_rank,tail.branch_excluded,tail.branch_rank_start,tail.conversation_row $(, $value)*],
        ).map_err(sql)?;
        if written!=1 {
            Err(Error::TerminalViolation(format!("conflicting or closed execution owner at sequence {}",tail.through)))
        } else {
            Ok(())
        }
    }};
    ($db:expr,$tail:expr,$through:expr,guard $guard:literal, $extra:literal $(, $value:expr)* $(,)?) => {{
        let tail=$tail;
        let written=$db.execute_cached(
            concat!("UPDATE conversations SET event_seq=?1,transcript=?2,trace_total=?3,
            surface_revision=?4,transcript_count=?5,
            turn_ordinal=?6,branch_turn_rank=?7,branch_excluded=?8,branch_rank_start=?9",$extra," WHERE id=?10",$guard),
            params![$through,tail.transcript,tail.trace_total,tail.surface_revision,tail.transcript_count,
                    tail.turn_ordinal,tail.branch_turn_rank,tail.branch_excluded,tail.branch_rank_start,tail.conversation_row $(, $value)*],
        ).map_err(sql)?;
        if written!=1 {
            Err(Error::TerminalViolation(format!("conflicting or closed execution owner at sequence {}",tail.through)))
        } else {
            Ok(())
        }
    }};
}

fn goal(batch: &crate::AdoptedBatch) -> Result<Option<String>, Error> {
    crate::inbox::admitted_goal(&batch.items)
        .map(|goal| encode(&goal, "round goal"))
        .transpose()
}

pub(super) fn adopt(
    db: &Connection,
    tail: &super::journal::JournalTail,
    batch: &crate::AdoptedBatch,
) -> Result<(), Error> {
    let Some(adoption) = &batch.adoption else {
        return Ok(());
    };
    advance!(db,tail,tail.through,guard "",
        record "CASE WHEN active_attempt IS NULL AND ?11 IS NOT NULL THEN '$.round_goal' END,json(?11)",
        ",pending_count=?12,mutation=?13,task=json_set(CASE WHEN task->>'$.phase' IN ('begin','prepare','after_tools') THEN task ELSE json_object('phase','begin') END,
                    '$.adoptions',json_insert(coalesce(task->'$.adoptions','[]'),'$[#]',?14))",
        goal(batch)?,tail.pending_count,tail.mutation,adoption.sequence
    )
}

pub(super) fn start(
    db: &Connection,
    tail: &super::journal::JournalTail,
    step: &RuntimeEventEnvelope,
    phase: &str,
    batch: Option<&crate::AdoptedBatch>,
) -> Result<(), Error> {
    let Event::AttemptStarted { attempt_id } = &step.event else {
        unreachable!("validated start")
    };
    let ordinal = attempt_id.conversation_ordinal(&step.conversation_id);
    let adoption = batch.and_then(|batch| batch.adoption.as_ref());
    advance!(db,tail,tail.through,
        guard " AND active_attempt IS NULL AND (?12 IS NULL OR ?12>coalesce(attempt_ordinal,-1))",
        record "CASE WHEN record->>'$.malformed' > 0 THEN '$.malformed' END,0,
                CASE WHEN ?16 IS NOT NULL THEN '$.round_goal' END,json(?16),
                CASE WHEN ?17>inbound_seq AND record->>'$.admission_pause' IS NOT NULL THEN '$.admission_pause' END,NULL",
        ",inbound_seq=?17,pending_count=?18,mutation=?19,active_attempt=?11,active_since=?13,closed_turn=0,interrupted_runs=0,
          task=json_set(coalesce(task,'{}'),'$.phase',?14,
              CASE WHEN ?15 IS NOT NULL THEN '$.adoptions' END,json_insert(coalesce(task->'$.adoptions','[]'),'$[#]',?15)),
          attempt_ordinal=max(coalesce(attempt_ordinal,-1),coalesce(?12,-1))",
        attempt_id.as_str(), ordinal, step.sequence,phase,
        adoption.map(|fact|fact.sequence),batch.map(goal).transpose()?.flatten(),
        tail.received,tail.pending_count,tail.mutation
    )
}

pub(super) fn model_text(
    db: &Connection,
    tail: &super::journal::JournalTail,
    start: &super::PublicationStreamStart,
    next: Option<&crate::work::Step>,
) -> Result<(), Error> {
    advance!(db,tail,tail.through,
        guard " AND primary_request=?11 AND task->>'$.phase'='request' AND active_attempt=?12",
        record "CASE WHEN record->>'$.malformed'>0 THEN '$.malformed' END,0,
                CASE WHEN ?14 IS NULL AND record->>'$.round_goal' IS NOT NULL THEN '$.round_goal' END,NULL",
        ",closed_turn=?13,interrupted_runs=0,task=?14,
          active_attempt=CASE WHEN ?14 IS NOT NULL THEN active_attempt END,
          last_closed_start=CASE WHEN ?14 IS NULL THEN active_since ELSE last_closed_start END,
          active_since=CASE WHEN ?14 IS NOT NULL THEN active_since END",
        start.request_id.as_str(),start.attempt_id.as_str(),tail.closed_turn,
        next.map(|step|encode(step,"next step")).transpose()?
    )
}

pub(super) fn model_tools(
    db: &Connection,
    tail: &super::journal::JournalTail,
    start: &super::PublicationStreamStart,
    batch: crate::work::BatchPolicy<'_>,
) -> Result<(), Error> {
    advance!(db,tail,tail.through,
        guard " AND primary_request=?11 AND task->>'$.phase'='request' AND active_attempt=?12",
        record "CASE WHEN ?15>0 OR record->>'$.malformed'>0 THEN '$.malformed' END,?15",
        ",task=json_object('phase','tools','assistant',?13,'pre',?14,'post',json(?16))",
        start.request_id.as_str(),start.attempt_id.as_str(),start.message_id.as_str(),
        batch.pre.map(|p|p.key.as_str()),batch.malformed_batches,
        batch.post.map(|plan|encode(plan,"post-tool plan")).transpose()?
    )
}

pub(super) fn register_call(
    db: &Connection,
    step: &RuntimeEventEnvelope,
    resume: Option<&crate::work::ToolResume>,
) -> Result<(), Error> {
    let Event::ToolExecutionStarted { tool_call_id, .. } = &step.event else {
        return Ok(());
    };
    let Some(attempt) = &step.attempt_id else {
        return Ok(());
    };
    own(
        db,
        "foreground_call",
        &encode(&(attempt, tool_call_id), "call key")?,
        step.sequence,
        resume,
        "running",
    )
}

pub(super) fn release_call(
    db: &Connection,
    step: &RuntimeEventEnvelope,
    message: Option<&MessageBlock>,
) -> Result<Option<crate::script::Handover>, Error> {
    let Event::ToolMessageCommitted {
        message_id,
        tool_call_id,
    } = &step.event
    else {
        return Err(Error::InvalidReference(
            "missing canonical tool result".into(),
        ));
    };
    let owner = if step.attempt_id.is_none() {
        super::canonical::tool_result_owner(db, message_id, tool_call_id, step.sequence)?
    } else {
        None
    };
    let Some(attempt) = step
        .attempt_id
        .as_ref()
        .or_else(|| owner.as_ref().map(|o| &o.attempt_id))
    else {
        return Ok(None);
    };
    let key = encode(&(attempt, tool_call_id), "call key")?;
    if let Some(MessageBlock::Tool(tool)) = message
        && tool.tool_id.as_str() == rustx_transcript::tools::types::CODE_MODE_TOOL_ID
    {
        return super::script::complete(db, &key, &tool.occurrence);
    }
    finish(db, "foreground_call", &key)?;
    Ok(None)
}

pub(super) fn entries(db: &Connection, tail: &super::journal::JournalTail) -> Result<(), Error> {
    advance!(db,tail,tail.through,guard "","")
}

pub(super) fn finish_tools(
    db: &Connection,
    tail: &super::journal::JournalTail,
    turn: &RuntimeEventEnvelope,
    assistant: &MessageId,
    advance: bool,
    script: Option<&crate::script::Handover>,
) -> Result<(), Error> {
    advance!(db,tail,tail.through,
        guard " AND active_attempt=?11 AND task->>'$.phase'='tools' AND task->>'$.assistant'=?12",
        ",closed_turn=?13,interrupted_runs=0,
           task=CASE WHEN ?14 THEN json_set(json_object('phase','after_tools','anchor',?2,'assistant',?12),
                   CASE WHEN task->>'$.post.key' IS NOT NULL THEN '$.post' END,task->>'$.post.key',
                   CASE WHEN ?15 IS NOT NULL THEN '$.script' END,json(?15))
                ELSE json_object('phase','complete') END",
        turn.attempt_id.as_ref().map(AttemptId::as_str),assistant.as_str(),tail.closed_turn,advance,
        script.map(|value|encode(value,"script binding")).transpose()?
    )
}

/// The same update publishes the entry cursor and advances the owning phase.
/// A newer generation supersedes its predecessor. A late terminal can only
/// release its own slot.
#[allow(clippy::too_many_lines)]
pub(super) fn commit(
    db: &Connection,
    step: &RuntimeEventEnvelope,
    tail: &super::journal::JournalTail,
    append: super::journal::Append<'_>,
) -> Result<(), Error> {
    use super::journal::Append;
    let through = match append {
        Append::Request { through } => through,
        _ => step.sequence,
    };
    let actor = step.attempt_id.as_ref().map(AttemptId::as_str);
    macro_rules! update {
        ($extra:literal $(, $value:expr)* $(,)?) => {{
            update!(guard "",$extra $(,$value)*);
        }};
        (guard $guard:literal, $(record $fields:literal,)? $extra:literal $(, $value:expr)* $(,)?) => {{
            advance!(db,tail,through,guard $guard, $(record $fields,)? $extra $(, $value)* )?;
            return Ok(());
        }};
    }
    match &step.event {
        Event::AttemptStarted { .. } => {
            return start(db, tail, step, "begin", None);
        }
        Event::TurnStarted => {
            update!(
                ",task=CASE WHEN active_attempt=?11 THEN json_set(coalesce(task,'{}'),'$.phase','prepare') ELSE task END",
                actor
            );
        }
        Event::TurnCompleted => {
            if let Some(turn) = step.turn_id.as_ref().and_then(super::journal::turn_number) {
                if matches!(append, Append::WorkflowCorrection) {
                    update!(
                        guard " AND active_attempt=?11",
                        record "'$.workflow_correction',?12",
                        ",closed_turn=?12,interrupted_runs=0,task=json_object('phase','begin')",
                        actor,turn
                    );
                }
                update!(
                    ",closed_turn=CASE WHEN active_attempt=?11 THEN ?12 ELSE closed_turn END,
                     interrupted_runs=CASE WHEN active_attempt=?11 THEN 0 ELSE interrupted_runs END",
                    actor,
                    turn
                );
            }
        }
        Event::AttemptCompleted { attempt_id, .. }
        | Event::AttemptTimedOut { attempt_id }
        | Event::AttemptCancelled { attempt_id, .. }
        | Event::AttemptFailed { attempt_id, .. }
        | Event::AttemptLimitExceeded { attempt_id, .. } => {
            let failed_through = match append {
                Append::RejectedInput(through) => Some(through),
                _ => None,
            };
            update!(
                guard "",
                record "CASE WHEN active_attempt=?11 AND record->>'$.round_goal' IS NOT NULL THEN '$.round_goal' END,NULL,
                        CASE WHEN ?12=inbound_seq AND pending_count>0
                          AND record->>'$.admission_pause' IS NULL THEN '$.admission_pause' END,'preparation'",
                ",last_closed_start=CASE WHEN active_attempt=?11 THEN active_since ELSE last_closed_start END,
                  active_attempt=CASE WHEN active_attempt<>?11 THEN active_attempt END,
                  active_since=CASE WHEN active_attempt<>?11 THEN active_since END,
                  task=CASE WHEN active_attempt IS NOT ?11 THEN task END",
                attempt_id.as_str(), failed_through
            );
        }
        Event::ContextContributionEmitted { .. } => return Ok(()),
        Event::ModelRequestStarted {
            owner: ModelRequestOwner::Agent { identity },
            request_id,
            ..
        } => {
            update!(
                guard " AND active_attempt=?12 AND
                    ((?13 AND task->>'$.phase' IN ('prepare','after_tools')) OR
                     (NOT ?13 AND (task->>'$.phase'='retry' OR
                       (task->>'$.phase'='rebuild' AND task->>'$.stage' IN ('corrective','prepared')))))",
                record "CASE WHEN ?13 THEN '$.step_seq' END,(record->>'$.step_seq')+1,
                        CASE WHEN ?13 THEN '$.tools' END,?14",
                ",pending_count=?15,mutation=?16,primary_request=?11,interrupted_runs=0,
                  task=CASE WHEN ?13 THEN json_object('phase','request')
                       ELSE json_object('phase','request','correction',task->>'$.correction',
                          'poll',CASE WHEN task->>'$.phase'='retry' THEN task->'$.poll' END) END",
                request_id.as_str(), actor, identity.retry_number == 0, step.sequence, tail.pending_count, tail.mutation
            );
        }
        Event::ModelRequestCompleted {
            owner: ModelRequestOwner::Agent { .. },
            request_id,
            ..
        }
        | Event::ModelRequestFailed {
            owner: ModelRequestOwner::Agent { .. },
            request_id,
            ..
        } => {
            update!(
                guard " AND primary_request=?11 AND task->>'$.phase'='request'",
                ",task=CASE WHEN ?12 THEN json_object('phase','complete')
                       WHEN ?13 THEN json_set(task,'$.phase','rebuild','$.stage',json_object('compact',?1))
                       ELSE json_set(task,'$.phase','failed') END",
                request_id.as_str(), matches!(step.event, Event::ModelRequestCompleted { .. }), matches!(append,Append::Compact)
            );
        }
        Event::CompactionCompleted { .. } => {
            update!(
                ",task=CASE WHEN task->>'$.phase'='rebuild' AND task->>'$.stage.compact' IS NOT NULL
                          THEN json_set(task,'$.stage','activate') ELSE task END"
            );
        }
        Event::ModelRetryScheduled {
            failed_request_id,
            retry_delay_ms,
            recovery,
            ..
        } => {
            let correction = match (recovery, append) {
                (
                    rustx_events::types::ModelRetryRecovery::CorrectiveGeneration,
                    Append::Retry(sequence),
                ) => Some(sequence),
                (rustx_events::types::ModelRetryRecovery::CorrectiveGeneration, _) => {
                    return Err(Error::InvalidReference(
                        "correction requires the failed request in this commit".into(),
                    ));
                }
                _ => None,
            };
            let wait = match (recovery, retry_delay_ms) {
                (rustx_events::types::ModelRetryRecovery::TransientBackoff, Some(delay)) => {
                    let due_ms = step
                        .timestamp
                        .timestamp_millis()
                        .saturating_add(i64::try_from(*delay).unwrap_or(i64::MAX));
                    Some(encode(
                        &crate::work::RetryWait {
                            due_ms,
                            delay_ms: *delay,
                        },
                        "retry wait",
                    )?)
                }
                _ => None,
            };
            update!(
                guard " AND primary_request=?11 AND (task->>'$.phase'='failed' OR (?15 AND task->>'$.stage'='activate')) AND active_attempt=?12",
                ",task=CASE WHEN ?13 IS NOT NULL THEN json_set(task,'$.phase','retry','$.wait',json(?13))
                     WHEN ?14 IS NOT NULL THEN json_set(task,'$.phase','rebuild','$.stage','corrective','$.correction',?14)
                     WHEN ?15 THEN json_set(task,'$.phase','rebuild','$.stage','prepared')
                     ELSE task END",
                failed_request_id.as_str(), actor, wait, correction,
                matches!(recovery, rustx_events::types::ModelRetryRecovery::ContextOverflowCompact)
            );
        }
        #[cfg(any(test, feature = "test-hooks"))]
        Event::AssistantMessageCommitted {
            message_id,
            aborted: false,
        } => {
            if let Some(pending) = append.message()
                && pending.has_calls()
            {
                let batch = crate::work::BatchPolicy::default();
                update!(
                    guard "",
                    record "CASE WHEN ?14>0 OR record->>'$.malformed'>0 THEN '$.malformed' END,?14",
                    ",task=CASE WHEN active_attempt IS NOT ?11 OR ?11 IS NULL OR task->>'$.phase'='request' THEN task
                               WHEN task->>'$.phase'='complete' AND primary_request IS NOT NULL
                                    THEN json_object('phase','tools','assistant',?12,'pre',?13,'post',json(?15))
                               ELSE json_object('phase','complete') END",
                    actor, message_id.as_str(), batch.pre.map(|plan|plan.key.as_str()), batch.malformed_batches,
                    batch.post.map(|plan| encode(plan,"post-tool plan")).transpose()?
                );
            }
            update!(
                guard "",
                record "CASE WHEN active_attempt=?11 AND record->>'$.malformed'>0 THEN '$.malformed' END,0",
                "", actor
            );
        }
        Event::HookStopBoundary { boundary } => {
            update!(
                ",stop_boundary=?11,
                 task=CASE WHEN ?12 THEN json_object('phase','stop')
                      WHEN task->>'$.phase'='stop' THEN json_object('phase','begin') ELSE task END",
                boundary
                    .as_ref()
                    .map(|b| encode(b, "stop hooks"))
                    .transpose()?,
                boundary
                    .as_ref()
                    .is_some_and(|b| b.state != rustx_transcript::hooks::StopBoundaryState::Spent)
            );
        }
        Event::ToolExecutionStarted { .. } => {
            let resume = if let Append::Resumable(_, grant) = append {
                Some(grant)
            } else {
                None
            };
            register_call(db, step, resume)?;
            if let Append::Resumable(assistant, _) = append {
                update!(guard " AND active_attempt=?11 AND task->>'$.phase'='tools' AND task->>'$.assistant'=?12", "", actor, assistant.as_str());
            }
        }
        Event::ToolExecutionCompleted { tool_call_id, .. }
        | Event::ToolExecutionFailed { tool_call_id, .. } => {
            if let Some(attempt) = actor {
                own(
                    db,
                    "foreground_call",
                    &encode(&(attempt, tool_call_id), "call key")?,
                    step.sequence,
                    None,
                    "waiting",
                )?;
            }
            if let Append::Finishing(_, Some(assistant)) = append {
                update!(guard " AND active_attempt=?11 AND task->>'$.phase'='tools' AND task->>'$.assistant'=?12", "", actor, assistant.as_str());
            }
        }
        Event::ToolMessageCommitted { .. } => {
            release_call(db, step, append.message().map(|entry| entry.message))?;
        }
        Event::BackgroundExecutionCommitted { execution_id, .. } => own(
            db,
            "active_job",
            execution_id.as_str(),
            step.sequence,
            None,
            "running",
        )?,
        Event::BackgroundTerminalPublished { execution_id, .. } => {
            finish(db, "active_job", execution_id.as_str())?;
        }
        Event::AgentActivationAdmission {
            activation_id,
            phase,
            ..
        } => {
            use rustx_events::types::AgentActivationAdmissionPhase;
            match phase {
                AgentActivationAdmissionPhase::Reserved => own(
                    db,
                    "agent_admission",
                    activation_id.as_str(),
                    step.sequence,
                    None,
                    "waiting",
                )?,
                AgentActivationAdmissionPhase::RolledBack {
                    physical_settlement_proven: true,
                } => finish(db, "agent_admission", activation_id.as_str())?,
                AgentActivationAdmissionPhase::RolledBack {
                    physical_settlement_proven: false,
                } => {}
            }
            update!(
                ",subagent_ordinal=max(subagent_ordinal,?11)",
                activation_id
                    .conversation_ordinal(&step.conversation_id)
                    .unwrap_or(0)
            );
        }
        Event::SubagentOwnershipCommitted {
            subagent_id,
            child_agent_id,
            task_name,
            origin,
            admitted_authority,
            ..
        } => {
            if task_name.is_some() && admitted_authority.is_none() {
                finish(db, "agent_admission", subagent_id.as_str())?;
            }
            super::children::bind(
                db,
                step.sequence,
                child_agent_id,
                subagent_id,
                task_name
                    .as_ref()
                    .map(rustx_events::runtime::subagent::AgentTaskName::as_str),
                origin.once(),
            )?;
            update!(
                ",subagent_ordinal=max(subagent_ordinal,?11)",
                subagent_id
                    .conversation_ordinal(&step.conversation_id)
                    .unwrap_or(0)
            );
        }
        Event::SubagentPhysicalSettlementProven { subagent_id, .. } => {
            db.execute_cached(
                "UPDATE tasks SET status='terminal' WHERE conversation_id=rustx_conversation_row()
                    AND kind='active_child' AND record->>'$.activation'=?1 AND status='waiting'",
                [subagent_id.as_str()],
            )
            .map_err(sql)?;
        }
        Event::SubagentTerminalPublished {
            subagent_id,
            physical_settlement_proven,
            ..
        }
        | Event::SubagentTerminalSettled {
            subagent_id,
            physical_settlement_proven,
            ..
        } => {
            db.execute_cached(
                "UPDATE tasks SET status=?2,record=json_set(record,'$.terminal',?3)
                 WHERE conversation_id=rustx_conversation_row() AND kind='active_child'
                   AND record->>'$.activation'=?1 AND status='running'",
                params![
                    subagent_id.as_str(),
                    if *physical_settlement_proven {
                        "terminal"
                    } else {
                        "waiting"
                    },
                    step.sequence
                ],
            )
            .map_err(sql)?;
            update!(
                ",subagent_ordinal=max(subagent_ordinal,?11)",
                subagent_id
                    .conversation_ordinal(&step.conversation_id)
                    .unwrap_or(0)
            );
        }
        _ => {}
    }
    update!("");
}

pub(super) fn is_working(db: &Connection) -> Result<bool, Error> {
    db.query_row_cached(
        "SELECT pending_count<>0 OR active_attempt IS NOT NULL OR
            task IS NOT NULL OR
            EXISTS(SELECT 1 FROM tasks INDEXED BY tasks_open WHERE conversation_id=rustx_conversation_row()
              AND status<>'terminal' AND kind IN ('foreground_call','active_child','active_job') AND (kind<>'active_child' OR status='running'))
         FROM conversations WHERE id=rustx_conversation_row()",[],|row|row.get(0)
    ).map_err(sql)
}

impl super::SessionReader {
    pub fn has_idle_history(&self) -> Result<bool, Error> {
        self.read_transaction(|db| {
            let seq:Option<u64> = db.query_row_cached(
                "SELECT event_seq FROM conversations WHERE id=rustx_conversation_row()
                    AND record->>'$.initialized'=1
                    AND (transcript>0 OR coalesce(parent_through,0)>0)
                    AND pending_count=0
                    AND active_attempt IS NULL AND task IS NULL
                    AND NOT EXISTS(SELECT 1 FROM todo_marks
                        WHERE conversation_id=rustx_conversation_row())
                    AND NOT EXISTS(SELECT 1 FROM tasks INDEXED BY tasks_open
                        WHERE conversation_id=rustx_conversation_row() AND status<>'terminal')
                    AND NOT EXISTS(SELECT 1 FROM output_chunks WHERE conversation_id=rustx_conversation_row())",
                [], |row|row.get(0),
            ).optional().map_err(sql)?;
            let Some(through) = seq else {return Ok(false)};
            Ok(crate::records::documents::live_revision(
                db, self.conversation_id.as_str(), super::inbox::GOAL_KIND, "",
            )?.is_none() && !super::observation_state::latest_compaction_operations(db,through)?
                .iter().any(|operation| !operation.phase.is_terminal()))
        })
    }
}

impl crate::Session {
    pub fn checkpoint_deferred(
        &self,
        snapshot: &crate::model::snapshot::RequestSnapshot,
        previous: Option<&crate::work::DeferredPoll>,
        next: &crate::work::DeferredPoll,
    ) -> Result<(), Error> {
        let attempt = snapshot.identity.attempt_id.clone();
        let request = snapshot.request_id.clone();
        let expected = previous
            .map(|state| encode(state, "deferred response"))
            .transpose()?;
        let encoded = encode(next, "deferred response")?;
        self.write_batch(move |transaction| {
            let updated = transaction.execute_cached(
                "UPDATE conversations SET task=json_set(task,'$.poll',json(?1)) WHERE id=rustx_conversation_row()
                 AND active_attempt=?2 AND primary_request=?3 AND task->>'$.phase'='request' AND task->'$.poll' IS ?4",
                params![encoded, attempt.as_str(), request.as_str(), expected],
            ).map_err(sql)?;
            if updated != 1 {
                return Err(Error::TerminalViolation("stale deferred response".into()));
            }
            Ok(())
        })?;
        if matches!(next, crate::work::DeferredPoll::Fetching(_)) {
            self.begin_output(snapshot);
        }
        Ok(())
    }
}

macro_rules! task_columns {
    () => {
        "task,active_attempt,closed_turn,interrupted_runs,primary_request,stop_boundary,
         coalesce(record->>'$.malformed',0),record->>'$.round_goal',
         (record->>'$.aborted_attempt'=active_attempt) IS 1"
    };
}
pub(super) use task_columns;

pub(super) fn read_task(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> rusqlite::Result<Result<Option<Task>, Error>> {
    let Some(json) = row.get::<_, Option<String>>(index)? else {
        return Ok(Ok(None));
    };
    let attempt = row.get::<_, Option<String>>(index + 1)?.map(AttemptId::new);
    let closed_turn = row.get(index + 2)?;
    let interrupted_runs = row.get(index + 3)?;
    let request = row.get::<_, Option<String>>(index + 4)?.map(RequestId::new);
    let stop = row.get::<_, Option<String>>(index + 5)?;
    let malformed_batches = row.get(index + 6)?;
    let goal = row.get::<_, Option<String>>(index + 7)?;
    let cancelled = row.get(index + 8)?;
    Ok(decode(&json, "generation step").and_then(|step| {
        Ok(Some(Task {
            cancelled,
            goal: goal.map(|g| decode(&g, "round goal")).transpose()?,
            malformed_batches,
            attempt,
            stop: stop.map(|s| decode(&s, "stop hooks")).transpose()?,
            closed_turn,
            interrupted_runs,
            request,
            step,
        }))
    }))
}

impl crate::Session {
    pub(crate) fn failed_generation(
        &self,
        sequence: u64,
    ) -> Result<Box<rustx_model::error::ModelError>, Error> {
        let Some(RuntimeEventEnvelope {
            event: Event::ModelRequestFailed { error, .. },
            ..
        }) = super::journal::find_event_at_sequence(&*self.lock()?, sequence)?
        else {
            return Err(storage(format!("missing failed request at {sequence}")));
        };
        Ok(Box::new(error))
    }

    pub fn task_input(&self, adoptions: &[u64]) -> Result<Vec<MessageId>, Error> {
        if adoptions.is_empty() {
            return Ok(Vec::new());
        }
        self.read_transaction(|db| {
            let mut ids = Vec::new();
            for &seq in adoptions {
                let Some(RuntimeEventEnvelope {
                    event: Event::InboundTurnAdopted { message_ids },
                    ..
                }) = super::journal::find_event_at_sequence(db, seq)?
                else {
                    return Err(storage(format!("missing generation input at {seq}")));
                };
                ids.extend(message_ids);
            }
            Ok(ids)
        })
    }
}

pub(super) fn leases(db: &Connection, foreground: bool) -> Result<OpenWork, Error> {
    macro_rules! header {
        ($columns:expr) => {
            concat!("SELECT subagent_ordinal,
                EXISTS(SELECT 1 FROM tasks INDEXED BY tasks_open WHERE conversation_id=rustx_conversation_row()
                       AND status<>'terminal' AND kind='imported_call'),",
                $columns, " FROM conversations WHERE id=rustx_conversation_row()")
        };
    }
    let query = if foreground {
        header!(task_columns!())
    } else {
        header!("primary_request")
    };
    let mut work = db
        .query_row_cached(query, [], |row| {
            let task = if foreground {
                read_task(row, 2)?
            } else {
                Ok(None)
            };
            let latest_primary_request = row
                .get::<_, Option<String>>("primary_request")?
                .map(RequestId::new);
            let highest_subagent_ordinal = row.get(0)?;
            let has_imports = row.get(1)?;
            Ok(task.map(|task| OpenWork {
                has_imports,
                task,
                highest_subagent_ordinal,
                latest_primary_request,
                ..OpenWork::default()
            }))
        })
        .map_err(sql)??;
    let mut conv_key: Option<String> = None;
    let mut statement = db
        .prepare_cached(
            "SELECT e.wire_sequence, e.wire_conversation_id, e.event_id, e.attempt_num, e.attempt_id, e.turn_num, e.turn_id, e.event_timestamp, e.event_json, active.sequence FROM (
                SELECT CASE WHEN kind='active_child' THEN record->>'$.owner' ELSE record->>0 END AS sequence
                FROM tasks INDEXED BY tasks_open
                WHERE conversation_id=rustx_conversation_row() AND status<>'terminal'
                  AND kind IN ('active_child','active_job') AND (kind<>'active_child' OR status='running')
            ) active LEFT JOIN entries e ON e.conversation_id=rustx_conversation_row() AND e.wire_sequence=active.sequence",
        )
        .map_err(sql)?;
    let mut rows = statement.query([]).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        let sequence: u64 = row.get(9).map_err(sql)?;
        let Some(_) = row.get::<_, Option<String>>(8).map_err(sql)? else {
            return Err(storage(format!("missing task payload at {sequence}")));
        };
        let key = match conv_key.as_deref() {
            Some(key) => key,
            None => conv_key.insert(
                db.query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
                    .map_err(sql)?,
            ),
        };
        load_owned(
            &mut work,
            super::event_envelope::decode_row(row, 0, key)?,
        )?;
    }
    work.background.sort_unstable_by_key(|job| job.sequence);
    work.subagents
        .sort_unstable_by(|a, b| a.subagent_id.cmp(&b.subagent_id));
    Ok(work)
}

fn load_owned(work: &mut OpenWork, entry: RuntimeEventEnvelope) -> Result<(), Error> {
    match entry.event {
        Event::SubagentOwnershipCommitted {
            subagent_id,
            child_agent_id,
            child_conversation_id,
            origin,
            agent,
            definition_digest,
            profile_digest,
            ownership,
            workspace,
            ..
        } => {
            work.subagents.push(SubagentEvidence {
                subagent_id,
                child_agent_id,
                child_conversation_id,
                origin,
                agent,
                definition_digest,
                profile_digest,
                ownership,
                started_at: entry.timestamp,
                workspace,
            });
            Ok(())
        }
        Event::BackgroundExecutionCommitted {
            intent,
            execution_id,
            job_id,
            tool_name,
            ..
        } => {
            work.background.push(BackgroundEvidence {
                sequence: entry.sequence,
                intent,
                execution_id,
                job_id,
                tool_name,
            });
            Ok(())
        }
        _ => Err(storage("invalid owned task payload")),
    }
}

impl crate::Session {
    pub(crate) fn call_tasks(&self) -> Result<crate::work::Calls, Error> {
        self.read_transaction(|db| {
            let mut calls = crate::work::Calls::new();
            let conv_key: String = db
                .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
                .map_err(sql)?;
            let mut query = db.prepare_cached(
                "SELECT t.record, e.wire_sequence, e.wire_conversation_id, e.event_id, e.attempt_num, e.attempt_id, e.turn_num, e.turn_id, e.event_timestamp, e.event_json, e.id
                 FROM tasks t INDEXED BY tasks_open
                 LEFT JOIN entries e ON e.conversation_id=rustx_conversation_row() AND e.wire_sequence=t.record->>0
                 WHERE t.conversation_id=rustx_conversation_row() AND t.status<>'terminal' AND t.kind='foreground_call'",
            ).map_err(sql)?;
            let mut rows=query.query([]).map_err(sql)?;
            while let Some(row)=rows.next().map_err(sql)? {
                let (position,resume): (u64, _) = decode(&row.get::<_,String>(0).map_err(sql)?,"foreground call")?;
                let Some(_) = row.get::<_, Option<String>>(9).map_err(sql)? else {
                    return Err(storage(format!("missing task payload at {position}")));
                };
                let entry = super::event_envelope::decode_row(row, 1, &conv_key)?;
                load_call(&mut calls,entry,resume,row.get(10).map_err(sql)?)?;
            }
            Ok(calls)
        })
    }
}

fn load_call(
    calls: &mut crate::work::Calls,
    entry: RuntimeEventEnvelope,
    resume: Option<Box<crate::work::ToolResume>>,
    position: u64,
) -> Result<(), Error> {
    let (call, tool_id, state) = match entry.event {
        Event::ToolExecutionStarted {
            tool_call_id,
            tool_id,
        } => (tool_call_id, tool_id, CallState::Started(resume)),
        Event::ToolExecutionCompleted {
            tool_call_id,
            tool_id,
            result,
        } => (
            tool_call_id,
            tool_id,
            CallState::Completed(PublishedResult {
                position: Some(position),
                result,
            }),
        ),
        Event::ToolExecutionFailed {
            tool_call_id,
            tool_id,
            error,
        } => (
            tool_call_id,
            tool_id,
            CallState::Completed(PublishedResult {
                position: None,
                result: std::sync::Arc::new(ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: ToolExecutionStatus::Failed { error },
                    content: Vec::new(),
                    duration_ms: 0,
                    exit_code: None,
                    artifacts: Vec::new(),
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                }),
            }),
        ),
        _ => return Err(storage("invalid open task payload")),
    };
    let owner = entry
        .attempt_id
        .ok_or_else(|| storage("missing tool owner"))?;
    calls.insert((owner, call), CallTask { tool_id, state });
    Ok(())
}

#[cfg(test)]
mod tests;

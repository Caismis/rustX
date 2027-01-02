//! One native lineage linearization point, never a destination execution replay.
use super::{Connection, StoreError, decode, seq_to_i64, storage};
use crate::reading::{
    InheritedTurnOutcome, LineageReadCut, TurnReadingProvenance, whole_adoption_prefix,
};
use crate::response::{AttemptEvidence, CompletedResponseProvenance, ResponseOrigin, add_usage};
use crate::working_set::SurfaceRevision;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{AttemptId, ConversationId, MessageId};
use rustx_transcript::message::types::MessageBlock;
use rustx_transcript::model::finish::ModelFinishReason;
use std::collections::{BTreeMap, BTreeSet};

pub fn read(
    connection: &Connection,
    conversation: &ConversationId,
    revision: SurfaceRevision,
) -> Result<LineageReadCut, StoreError> {
    read_at(connection, conversation, revision, None, None)
}

pub fn read_at(
    connection: &Connection,
    conversation: &ConversationId,
    revision: SurfaceRevision,
    activation: Option<rustx_model::context::checkpoint::ProjectionActivationId>,
    boundary: Option<(&MessageId, bool)>,
) -> Result<LineageReadCut, StoreError> {
    read_at_cut(
        connection,
        conversation,
        revision,
        activation,
        boundary,
        None,
    )
}

pub(super) fn read_frozen(
    connection: &Connection,
    conversation: &ConversationId,
    ledger: u64,
    through: u64,
    journal: u64,
) -> Result<LineageReadCut, StoreError> {
    read_at_cut(
        connection,
        conversation,
        SurfaceRevision::new(ledger),
        None,
        None,
        Some((through, journal)),
    )
}

#[allow(clippy::too_many_lines)]
fn read_at_cut(
    connection: &Connection,
    conversation: &ConversationId,
    revision: SurfaceRevision,
    activation: Option<rustx_model::context::checkpoint::ProjectionActivationId>,
    boundary: Option<(&MessageId, bool)>,
    frozen: Option<(u64, u64)>,
) -> Result<LineageReadCut, StoreError> {
    let mut read_cut = super::reading::cut(connection, conversation)?;
    if let Some((through, journal)) = frozen {
        read_cut.through = through;
        read_cut.journal = journal;
    }
    let inherited = super::forks::history(connection)?;
    let mut adopted_batches = inherited
        .as_ref()
        .map_or_else(Vec::new, |parent| parent.adopted_batches.clone());
    adopted_batches.extend(inherited_adopted_batches(connection)?);
    adopted_batches.extend(native_adopted_batches(connection)?);
    let revision = if boundary.is_none() {
        let through = usize::try_from(revision.get()).map_err(|_| {
            StoreError::InvalidReference("lineage revision exceeds platform size".into())
        })?;
        SurfaceRevision::new(whole_adoption_prefix(&adopted_batches, through) as u64)
    } else {
        revision
    };
    super::canonical::ledger::validate_surface_revision(connection, revision)?;
    let canonical = super::canonical::transcript::load_canonical_through(
        connection,
        seq_to_i64(revision.get())?,
    )?;
    #[cfg(feature = "issue-387-profile")]
    super::session_profile::LINEAGE_MESSAGES
        .fetch_add(canonical.len() as u64, std::sync::atomic::Ordering::Relaxed);
    let mut turns = inherited
        .as_ref()
        .map_or_else(Vec::new, |parent| parent.turns.clone());
    turns.extend(super::reading::lineage_turns(
        connection,
        conversation,
        read_cut.journal,
    )?);
    if frozen.is_none() && !turns.is_empty() {
        let referenced: BTreeSet<_> = canonical.iter().map(MessageBlock::id).collect();
        retain_turns(&mut turns, |id| referenced.contains(id));
    }
    let completed_responses = responses(
        connection,
        conversation,
        read_cut.journal,
        &canonical,
        inherited
            .as_ref()
            .map_or_else(Vec::new, |parent| parent.completed_responses.clone()),
    )?;
    let raw_tool_arguments =
        crate::sqlite::content::canonical_raw_arguments(connection, &canonical)?;
    let projection_len = if let Some((id, include)) = boundary {
        canonical.iter().position(|m| m.id() == id).ok_or_else(|| {
            StoreError::InvalidReference("missing selected canonical lineage boundary".into())
        })? + usize::from(include)
    } else {
        canonical.len()
    };
    let ledger = rustx_model::context::resources::LedgerFrontier(whole_adoption_prefix(
        &adopted_batches,
        projection_len,
    ) as u64);
    let projections = selected_projections(
        connection,
        conversation,
        ledger,
        read_cut.journal,
        activation,
        inherited.as_ref().map(|parent| &parent.projections),
    )?;
    let source_journal_through = if ledger.0 == read_cut.ledger_through {
        read_cut.journal
    } else {
        super::canonical::historical_prefix_journal(connection, conversation, ledger.0)?
    };
    let mut addresses = inherited_addresses(connection, conversation)?;
    addresses.last_job = super::jobs::frontier(connection)?;
    let mut names = connection
        .prepare_cached(
            "SELECT DISTINCT event_json->>'$.task_name' FROM entries INDEXED BY entries_kind
         WHERE conversation_id=rustx_conversation_row() AND kind_code=42 AND wire_sequence<=?1
           AND event_json->>'$.task_name' IS NOT NULL",
        )
        .map_err(|error| super::sqlite_error(&error, "prepare inherited Agent names"))?;
    let rows = names
        .query_map([source_journal_through], |row| row.get::<_, String>(0))
        .map_err(|error| super::sqlite_error(&error, "read inherited Agent names"))?;
    for row in rows {
        let name = row.map_err(|error| super::sqlite_error(&error, "decode Agent name"))?;
        addresses.agent_names.insert(
            rustx_events::runtime::subagent::AgentTaskName::parse(&name)
                .map_err(|error| storage(error.to_string()))?,
        );
    }
    Ok(LineageReadCut {
        addresses,
        adopted_batches,
        source_journal_through,
        projections,
        raw_tool_arguments,
        inbound_receipts: inbound_receipts(connection, ledger.0)?,
        child_reports: child_reports(connection, ledger.0)?,
        code_mode_history: code_mode_history(connection, ledger.0)?,
        read_cut,
        conversation_id: conversation.clone(),
        surface_revision: revision,
        canonical,
        completed_responses,
        turns,
    })
}

pub(super) fn inherited_addresses(
    connection: &Connection,
    conversation: &ConversationId,
) -> Result<crate::reading::InheritedAddresses, StoreError> {
    if let Some(parent) = super::forks::history(connection)? {
        return Ok(parent.addresses.clone());
    }
    crate::records::documents::read_document(
        connection,
        conversation.as_str(),
        "inherited_addresses",
        "root",
    )?
    .map(|doc| decode(&doc.content, "inherited addresses"))
    .transpose()
    .map(Option::unwrap_or_default)
}

pub(super) fn inbound_receipts(
    connection: &Connection,
    through: u64,
) -> Result<crate::reading::InboundReceipts, StoreError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT message_ordinal,header_json->'$.inbound' FROM ledger_message_headers
         WHERE message_ordinal<=?1 AND header_json->'$.inbound' IS NOT NULL",
        )
        .map_err(|error| storage(error.to_string()))?;
    let rows = statement
        .query_map([through], |row| {
            Ok((row.get::<_, usize>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| storage(error.to_string()))?;
    rows.map(|row| {
        let (ordinal, json) = row.map_err(|error| storage(error.to_string()))?;
        Ok((ordinal, decode(&json, "inherited producer receipt")?))
    })
    .collect()
}

pub(super) fn child_reports(
    connection: &Connection,
    through: u64,
) -> Result<crate::reading::ChildReports, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT m.message_ordinal, coalesce(m.record->'$.child_report', e.event_json->'$.report')
         FROM ledger_entries m LEFT JOIN event_refs r
           ON r.conversation_id=m.conversation_id AND r.scope_kind=2 AND r.ref_key=m.message_id
           AND r.kind_code=44
         LEFT JOIN entries e INDEXED BY entries_wire
           ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence
         WHERE m.message_ordinal<=?1 AND (m.record->'$.child_report' IS NOT NULL
           OR json_type(e.event_json,'$.report.archive')='object')"
    ).map_err(|error| storage(error.to_string()))?;
    let rows = statement
        .query_map([through], |row| {
            Ok((row.get::<_, usize>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| storage(error.to_string()))?;
    rows.map(|row| {
        let (ordinal, json) = row.map_err(|error| storage(error.to_string()))?;
        Ok((ordinal, decode(&json, "archived child report")?))
    })
    .collect()
}

fn code_mode_history(
    connection: &Connection,
    through: u64,
) -> Result<crate::CodeModeStoreHistory, StoreError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT message_ordinal,record->'$.code_mode_store' FROM ledger_entries
         WHERE message_ordinal IS NOT NULL AND message_ordinal<=?1
           AND json_type(record,'$.code_mode_store') IS NOT NULL",
        )
        .map_err(|error| super::sqlite_error(&error, "prepare Code Mode lineage"))?;
    let rows = statement
        .query_map([through], |row| {
            Ok((
                row.get::<_, usize>(0)?,
                std::sync::Arc::from(row.get::<_, String>(1)?),
            ))
        })
        .map_err(|error| super::sqlite_error(&error, "read Code Mode lineage"))?;
    rows.collect::<Result<_, _>>()
        .map(crate::CodeModeStoreHistory)
        .map_err(|error| super::sqlite_error(&error, "decode Code Mode lineage"))
}

pub(super) fn retain_turns(
    turns: &mut Vec<crate::reading::TurnReadingProvenance>,
    retained: impl Fn(&MessageId) -> bool,
) {
    turns.retain_mut(|turn| {
        if turn
            .prompt_message_id
            .as_ref()
            .is_some_and(|id| !retained(id))
        {
            turn.prompt_message_id = None;
        }
        let had_members = !turn.process_message_ids.is_empty();
        turn.process_message_ids.retain(&retained);
        if had_members {
            return !turn.process_message_ids.is_empty();
        }
        turn.preceding_message_id.as_ref().is_none_or(&retained)
    });
}

pub(super) fn inherited_adopted_batches(
    connection: &Connection,
) -> Result<Vec<std::ops::RangeInclusive<usize>>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT record->>'$.inherited_adoption',max(message_ordinal) FROM conversation_entries
         WHERE message_ordinal<=coalesce((SELECT record->>'$.seed.messages' FROM conversations WHERE rowid=rustx_conversation_row()),0)
           AND record->>'$.inherited_adoption' IS NOT NULL
         GROUP BY record->>'$.inherited_adoption' ORDER BY record->>'$.inherited_adoption'",
    ).map_err(|error| super::sqlite_error(&error, "prepare inherited adoption boundaries"))?;
    statement
        .query_map([], |row| Ok(row.get::<_, usize>(0)?..=row.get(1)?))
        .and_then(Iterator::collect)
        .map_err(|error| super::sqlite_error(&error, "read inherited adoption boundaries"))
}

fn native_adopted_batches(
    connection: &Connection,
) -> Result<Vec<std::ops::RangeInclusive<usize>>, StoreError> {
    let mut statement = connection
        .prepare_cached(concat!(
            "SELECT min(m.message_ordinal),max(m.message_ordinal)
             FROM entries a INDEXED BY entries_kind
             CROSS JOIN json_each(a.event_json,'$.message_ids') AS member
             CROSS JOIN entries m INDEXED BY entries_message_id
               ON m.conversation_id=a.conversation_id AND m.message_id=member.value
             WHERE a.conversation_id=rustx_conversation_row() AND a.kind_code=",
            journal_key!(inbound_turn_adopted),
            "
               AND a.wire_sequence IS NOT NULL AND m.message_id IS NOT NULL
             GROUP BY a.wire_sequence HAVING count(*)>1 ORDER BY min(m.message_ordinal)"
        ))
        .map_err(|error| super::sqlite_error(&error, "prepare lineage adoption boundaries"))?;
    statement
        .query_map([], |row| Ok(row.get::<_, usize>(0)?..=row.get(1)?))
        .and_then(Iterator::collect)
        .map_err(|error| super::sqlite_error(&error, "read lineage adoption boundaries"))
}

fn selected_projections(
    connection: &Connection,
    conversation: &ConversationId,
    ledger: rustx_model::context::resources::LedgerFrontier,
    journal: u64,
    activation: Option<rustx_model::context::checkpoint::ProjectionActivationId>,
    inherited: Option<&crate::projection::LineageProjections>,
) -> Result<crate::projection::LineageProjections, StoreError> {
    let through = activation.unwrap_or(rustx_model::context::checkpoint::ProjectionActivationId(
        i64::MAX as u64,
    ));
    if let Some(selected) = activation.filter(|a| a.0 > 0) {
        crate::sqlite::projection::validate_activation_boundary(
            connection,
            selected,
            ledger,
            rustx_model::context::resources::JournalFrontier(journal),
        )?;
    }
    let mut projections = crate::projection::LineageProjections::default();
    let mut parent = inherited;
    let mut after = rustx_model::context::checkpoint::ProjectionActivationId(0);
    loop {
        let page = crate::sqlite::projection::timeline_page(
            connection,
            after,
            64,
            Some((
                ledger,
                rustx_model::context::resources::JournalFrontier(journal),
                through,
            )),
            crate::context_resources::ResourceLimits::default().total_bytes,
        )?;
        if page.is_empty() {
            break;
        }
        if let Some(parent) = parent.take() {
            for checkpoint in parent.iter() {
                let checkpoint = checkpoint?;
                if checkpoint.activation.ledger <= ledger {
                    projections.push(&checkpoint)?;
                }
            }
        }
        after = page.last().unwrap().activation.activation;
        for record in page {
            let checkpoint = super::projection::load_checkpoint(connection, record.activation)?;
            crate::sqlite::projection::validate_current_dependencies(
                connection,
                conversation,
                &checkpoint.candidate,
            )?;
            if checkpoint.candidate.base_frontier > checkpoint.activation.ledger {
                return Err(StoreError::InvalidReference(
                    "checkpoint base exceeds activation boundary".into(),
                ));
            }
            projections.push(&checkpoint)?;
        }
    }
    if activation.is_some_and(|a| a.0 > 0 && after != a) {
        return Err(StoreError::InvalidReference(
            "missing selected historical checkpoint".into(),
        ));
    }
    match parent {
        Some(parent) => parent.through(ledger.0, u64::MAX),
        None => Ok(projections),
    }
}

fn responses(
    connection: &Connection,
    conversation: &ConversationId,
    through: u64,
    canonical: &[MessageBlock],
    mut inherited: Vec<CompletedResponseProvenance>,
) -> Result<Vec<CompletedResponseProvenance>, StoreError> {
    let wanted: BTreeSet<_> = canonical
        .iter()
        .filter_map(|message| match message {
            MessageBlock::Assistant(assistant) => Some(&assistant.id),
            _ => None,
        })
        .collect();
    inherited.extend(super::provenance::responses(connection)?);
    let mut completed: BTreeMap<MessageId, CompletedResponseProvenance> = inherited
        .into_iter()
        .filter(|response| wanted.contains(&response.closing_message_id))
        .map(|response| (response.closing_message_id.clone(), response))
        .collect();
    let mut attempts: BTreeMap<AttemptId, AttemptEvidence> = BTreeMap::new();
    let conv_key: String = connection
        .query_row("SELECT rustx_conversation()", [], |r| r.get(0))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut statement = connection.prepare("SELECT wire_sequence,wire_conversation_id,event_id,attempt_num,attempt_id,turn_num,turn_id,event_timestamp,event_json FROM entries INDEXED BY entries_wire WHERE conversation_id=rustx_conversation_row() AND wire_sequence<=?1 AND kind_code IN (2,6,3,4,5,7,8,9,10,11) AND (kind_code NOT IN (3,4,5) OR event_json->>'$.owner.type'='agent') ORDER BY wire_sequence")
        .map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let mut rows = statement
        .query([seq_to_i64(through)?])
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    while let Some(row) = rows
        .next()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
    {
        let event = super::event_envelope::decode_row(row, 0, &conv_key)?;
        if event.event.auxiliary_call_id().is_some() {
            continue;
        }
        let Some(id) = event.attempt_id.clone() else {
            continue;
        };
        let (terminal, response) = response_fact(
            connection,
            conversation,
            through,
            attempts.entry(id.clone()).or_default(),
            event,
            |message| Ok(wanted.contains(message)),
        )?;
        if terminal.is_some() {
            attempts.remove(&id);
        }
        if let Some(response) = response {
            completed.insert(response.closing_message_id.clone(), response);
        }
    }
    Ok(canonical
        .iter()
        .filter_map(|message| completed.remove(message.id()))
        .collect())
}

fn response_fact(
    connection: &Connection,
    conversation: &ConversationId,
    through: u64,
    evidence: &mut AttemptEvidence,
    event: RuntimeEventEnvelope,
    retained: impl FnOnce(&MessageId) -> Result<bool, StoreError>,
) -> Result<
    (
        Option<InheritedTurnOutcome>,
        Option<CompletedResponseProvenance>,
    ),
    StoreError,
> {
    use InheritedTurnOutcome as Outcome;
    let mut response = None;
    let terminal = match event.event {
        RuntimeEvent::AttemptStarted { .. } => {
            evidence.started_at = Some(event.timestamp);
            None
        }
        RuntimeEvent::AssistantMessageCommitted { message_id, .. } => {
            if retained(&message_id)? {
                evidence.members.insert(message_id.clone());
            }
            evidence.closing = Some(message_id);
            None
        }
        RuntimeEvent::ModelRequestStarted {
            request_id, model, ..
        } => {
            evidence.request_started(request_id, model);
            None
        }
        RuntimeEvent::ModelRequestCompleted {
            request_id,
            usage,
            generation,
            ..
        }
        | RuntimeEvent::ModelRequestFailed {
            request_id,
            usage,
            generation,
            ..
        } => {
            evidence
                .timing
                .terminal(&request_id, generation, usage.as_ref());
            if let Some(usage) = usage {
                evidence.reports += 1;
                add_usage(&mut evidence.usage, &usage);
            }
            None
        }
        RuntimeEvent::AttemptCompleted { finish_reason, .. } => {
            if matches!(
                finish_reason,
                ModelFinishReason::Stop | ModelFinishReason::Refusal
            ) && let Some(closing) = evidence
                .closing
                .take()
                .filter(|id| evidence.members.contains(id))
            {
                let id = event
                    .attempt_id
                    .ok_or_else(|| storage("response attempt missing"))?;
                let retry_message_id = super::reading::attempt_prompt(connection, &id, through)?;
                response = Some(CompletedResponseProvenance {
                    process_message_ids: std::mem::take(&mut evidence.members)
                        .into_iter()
                        .collect(),
                    closing_message_id: closing.clone(),
                    origin: ResponseOrigin {
                        conversation_id: conversation.clone(),
                        attempt_id: id,
                        closing_message_id: closing,
                    },
                    completed_at: event.timestamp,
                    retry_message_id,
                    timing: evidence
                        .timing
                        .summary(evidence.started_at, event.timestamp),
                    usage: (evidence.requests > 0 && evidence.requests == evidence.reports)
                        .then(|| evidence.usage.take())
                        .flatten(),
                    models: std::mem::take(&mut evidence.models),
                });
            }
            Some(Outcome::Completed)
        }
        RuntimeEvent::AttemptCancelled { .. } => Some(Outcome::Cancelled),
        RuntimeEvent::AttemptFailed { .. } => Some(Outcome::Failed),
        RuntimeEvent::AttemptTimedOut { .. } => Some(Outcome::TimedOut),
        RuntimeEvent::AttemptLimitExceeded { .. } => Some(Outcome::LimitExceeded),
        _ => None,
    };
    Ok((terminal, response))
}

pub(super) type SelectedAttempt = (
    Option<TurnReadingProvenance>,
    Option<CompletedResponseProvenance>,
);

pub(super) fn retained_message(
    connection: &Connection,
    id: &MessageId,
    ledger: u64,
) -> Result<bool, StoreError> {
    use super::statements::FixedStatements;
    connection
        .query_row_cached(
            "SELECT message_ordinal<=?2 FROM conversation_entries WHERE message_id=?1",
            rusqlite::params![id.as_str(), ledger],
            |row| row.get(0),
        )
        .map_err(|error| super::sqlite_error(&error, "read retained message position"))
}

pub(super) fn selected_attempt(
    connection: &Connection,
    conversation: &ConversationId,
    attempt: &AttemptId,
    through: u64,
    retained: u64,
) -> Result<SelectedAttempt, StoreError> {
    use super::statements::FixedStatements;
    use rusqlite::{OptionalExtension, params};
    let sql_error = |err: rusqlite::Error| super::sqlite_error(&err, err.to_string());
    let mut statement = connection
        .prepare_cached(&super::observation_execution::EXECUTION_FACTS)
        .map_err(sql_error)?;
    let mut rows = statement
        .query(params![attempt.as_str(), through])
        .map_err(sql_error)?;
    let mut evidence = AttemptEvidence::default();
    let mut members = Vec::new();
    let mut end = None;
    let mut response = None;

    while let Some(row) = rows.next().map_err(sql_error)? {
        let event = super::event_envelope::decode_row(row, 0, conversation.as_str())?;
        let sequence = event.sequence;
        if event.conversation_id != *conversation
            || event.attempt_id.as_ref() != Some(attempt)
        {
            return Err(storage(
                "selected fork attempt disagrees with journal owner",
            ));
        }
        if !super::observation_execution::required(&event) {
            continue;
        }
        let timestamp = event.timestamp;
        let (terminal, completed) = response_fact(
            connection,
            conversation,
            through,
            &mut evidence,
            event,
            |id| {
                let kept = retained_message(connection, id, retained)?;
                if kept {
                    members.push(id.clone());
                }
                Ok(kept)
            },
        )?;
        if let Some(terminal) = terminal {
            end = Some((terminal, timestamp, sequence));
            response = completed;
        }
    }
    let Some(started_at) = evidence.started_at else {
        return Ok((None, response));
    };
    let (outcome, ended_at, preceding_message_id) = if let Some((outcome, time, sequence)) = end {
        let preceding = connection.query_row_cached(
            "SELECT CASE WHEN message_ordinal<=?2 THEN message_id END FROM main.entries INDEXED BY entries_visible_transcript
             WHERE conversation_id=rustx_conversation_row() AND transcript_kind IS NOT NULL AND transcript_kind='message'
               AND id<(SELECT position FROM conversation_entries WHERE wire_sequence=?1)
             ORDER BY id DESC LIMIT 1",
            params![sequence, retained],
            |row| row.get::<_, Option<String>>(0),
        ).optional().map_err(sql_error)?.flatten().map(MessageId::new);
        (outcome, Some(time), preceding)
    } else {
        (InheritedTurnOutcome::IncompleteAtCut, None, None)
    };
    if members.is_empty()
        && (evidence.closing.is_some()
            || preceding_message_id.is_none()
            || matches!(outcome, InheritedTurnOutcome::Completed))
    {
        return Ok((None, response));
    }
    let mut prompt_message_id = match &response {
        Some(response) => response.retry_message_id.clone(),
        None => super::reading::attempt_prompt(connection, attempt, through)?,
    };
    if let Some(id) = &prompt_message_id
        && !retained_message(connection, id, retained)?
    {
        prompt_message_id = None;
        if let Some(response) = &mut response {
            response.retry_message_id = None;
        }
    }
    Ok((
        Some(TurnReadingProvenance {
            id: crate::reading::ConversationTurnId {
                conversation_id: conversation.clone(),
                attempt_id: attempt.clone(),
            },
            process_message_ids: members,
            preceding_message_id,
            prompt_message_id,
            outcome,
            started_at: Some(started_at),
            ended_at,
            execution: None,
        }),
        response,
    ))
}

#[cfg(test)]
mod tests;

impl super::SessionReader {
    /// Resolve the selected message and immutable prefix coordinates in one snapshot.
    pub fn read_branch_anchor(
        &self,
        revision: SurfaceRevision,
        boundary: &MessageId,
        after: bool,
    ) -> Result<crate::reading::BranchAnchor, StoreError> {
        self.read_transaction(|tx| {
            self.conn.validate_fork_order(tx)?;
            branch_anchor(tx, &self.conversation_id, revision, boundary, after)
        })
    }
}

fn branch_anchor(
    tx: &Connection,
    conversation: &ConversationId,
    revision: SurfaceRevision,
    boundary: &MessageId,
    after: bool,
) -> Result<crate::reading::BranchAnchor, StoreError> {
    use super::statements::FixedStatements;
    use rusqlite::{OptionalExtension, params};
    let (through,journal,head,inherited_projection): (u64,u64,u64,u64) = tx.query_row_cached(
        "SELECT max(coalesce(parent_through,0),coalesce((SELECT id FROM entries WHERE conversation_id=c.id ORDER BY id DESC LIMIT 1),0)),
            record->>'$.event_seq',record->>'$.surface_revision',coalesce(record->>'$.parent_projection',0)
         FROM conversations c WHERE id=rustx_conversation_row()", [],
        |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))
        .map_err(|e|super::sqlite_error(&e,"read branch head"))?;
    if revision.get() > head {
        return Err(StoreError::InvalidReference(
            "branch revision exceeds head".into(),
        ));
    }
    let (position, owner): (u64, String) = tx
        .query_row_cached(
            "SELECT m.message_ordinal,c.key
         FROM ledger_entries m CROSS JOIN conversations c ON c.id=m.conversation_id
         WHERE m.message_id=?1 AND m.message_ordinal<=?2",
            params![boundary.as_str(), revision.get()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| super::sqlite_error(&e, "read selected lineage boundary"))?
        .ok_or_else(|| {
            StoreError::InvalidReference("missing selected canonical lineage boundary".into())
        })?;
    let retained = super::canonical::whole_ledger_prefix(tx, position - u64::from(!after))?;
    let message = super::canonical::ledger::load_message(tx, boundary)?;
    if after {
        let completed = if owner == conversation.as_str() {
            closing_response(tx, conversation, boundary, position, journal)?
        } else {
            let journal=tx.query_row("SELECT journal FROM fork_chain WHERE id=(SELECT id FROM conversations WHERE key=?1)",[&owner],|r|r.get(0))
                .map_err(|e|super::sqlite_error(&e,"read response owner"))?;
            let parent = super::SessionReader::open_fork_parent(
                ConversationId::new(owner),
                std::path::Path::new(tx.path().ok_or_else(|| storage("missing branch store"))?),
            )?;
            parent.read_transaction(|db| {
                closing_response(db, &parent.conversation_id, boundary, position, journal)
            })?
        };
        if !completed || position != revision.get() {
            return Err(StoreError::InvalidReference(
                "missing completed response boundary".into(),
            ));
        }
    }
    let source_journal_through = if retained == head {
        journal
    } else {
        super::canonical::historical_prefix_journal(tx, conversation, retained)?
    };
    let local = super::projection::selected_frontier(
        tx,
        Some((
            rustx_model::context::resources::LedgerFrontier(retained),
            rustx_model::context::resources::JournalFrontier(journal),
            rustx_model::context::checkpoint::ProjectionActivationId(i64::MAX as u64),
        )),
    )?;
    // Inherited activations are already frozen at the parent edge. The ledger
    // cap additionally excludes checkpoints after the new message boundary.
    let projection = if local == 0 {
        inherited_projection
    } else {
        local
    };
    Ok(crate::reading::BranchAnchor {
        conversation_id: conversation.clone(),
        message,
        position,
        retained,
        source_journal_through,
        through,
        journal,
        projection,
    })
}

fn closing_response(
    db: &Connection,
    owner: &ConversationId,
    id: &MessageId,
    position: u64,
    journal: u64,
) -> Result<bool, StoreError> {
    if let Some(attempt) = super::canonical::message_attempt(db, owner, position)? {
        return Ok(
            selected_attempt(db, owner, &AttemptId::new(attempt), journal, position)?
                .1
                .is_some_and(|r| &r.closing_message_id == id),
        );
    }
    Ok(
        super::provenance::selected_responses(db, std::slice::from_ref(id))?
            .iter()
            .any(|r| &r.closing_message_id == id),
    )
}

//! Schedule CAS and native inbound acceptance share one immediate transaction.
//!
//! A schedule is one current document keyed by its zero-padded ordinal.
//! The base carries its next due instant or completion instant. The two counters
//! live in one `schedule-control` document, and every committed command leaves
//! a `done` submission in the `schedule:<scope>` channel.
use super::{SqliteConversationStore, decode, encode, storage};
use crate::scheduler::{
    SCHEDULE_REQUEST_MUTATION_LIMIT, ScheduleAdmission, ScheduleBinding, ScheduleCommand,
    ScheduleCommandAuthority, ScheduleCommandResult, ScheduleId, ScheduleMutation,
    ScheduleRequestBudget, ScheduleSnapshot, ScheduleState, ScheduleSummary, ScheduleTarget,
    ScheduleTiming, ScheduleTriggerId, ScheduleTriggerReceipt, ScheduledTargetReceipt,
};
use crate::{ConversationStoreError, InboundDraft};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use rustx_types::message::{
    content::TextBlock,
    types::{InboundKind, UserContentBlock, UserMessageBlock, UserSource},
};
use rustx_types::runtime::identity::ConversationId;
use sha2::{Digest, Sha256};

#[cfg(test)]
mod tests;

#[allow(clippy::needless_pass_by_value)] // Owned map_err adapter.
fn sql(error: rusqlite::Error) -> ConversationStoreError {
    storage(format!("Scheduler: {error}"))
}
const SCHEDULE_KIND: &str = "schedule";
const CONTROL_KIND: &str = "schedule-control";
const ORDINAL_WIDTH: usize = 20;

/// The schedule ordinal, zero-padded so key order matches ordinal order.
fn schedule_key(ordinal: u64) -> String {
    format!("{ordinal:0ORDINAL_WIDTH$}")
}
fn ordinal_of(key: &str) -> Result<u64, ConversationStoreError> {
    key.parse().map_err(|_| storage("invalid schedule key"))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Control {
    next_ordinal: u64,
    generation: u64,
}

fn invalid(reason: impl Into<String>) -> ScheduleCommandResult {
    ScheduleCommandResult::Invalid {
        reason: reason.into(),
    }
}
fn bounded(title: &str, text: &str) -> bool {
    title.len() <= 480
        && !title.trim().is_empty()
        && title.chars().count() <= 120
        && text.len() <= 16 * 1024
        && !text.trim().is_empty()
}

fn increment(value: u64) -> Result<u64, ConversationStoreError> {
    value
        .checked_add(1)
        .filter(|v| i64::try_from(*v).is_ok())
        .ok_or(ConversationStoreError::SequenceExhausted)
}

/// The two Scheduler counters. A Conversation without a control document has
/// `(0, 0)`.
fn control(
    connection: &Connection,
    conversation: &ConversationId,
) -> Result<Control, ConversationStoreError> {
    Ok(read_control(connection, conversation)?.unwrap_or(Control {
        next_ordinal: 0,
        generation: 0,
    }))
}
fn read_control(
    connection: &Connection,
    conversation: &ConversationId,
) -> Result<Option<Control>, ConversationStoreError> {
    crate::records::documents::read_document(connection, conversation.as_str(), CONTROL_KIND, "")?
        .map(|value| decode(&value.content, "schedule control"))
        .transpose()
}

/// Store the counters as the control document's whole value.
fn put_control(
    tx: &Connection,
    conversation: &ConversationId,
    control: &Control,
) -> Result<(), ConversationStoreError> {
    crate::records::documents::put_document_current(
        tx,
        conversation.as_str(),
        CONTROL_KIND,
        "",
        None,
        None,
        &encode(control, "schedule control")?,
    )
}

/// Bump the generation. Every mutation whose durable schedule state changed
/// calls this once, so a stale summary or due page is rejected.
pub fn advance_generation(
    tx: &Connection,
    conversation: &ConversationId,
) -> Result<(), ConversationStoreError> {
    let mut control = control(tx, conversation)?;
    control.generation = increment(control.generation)?;
    put_control(tx, conversation, &control)
}

fn save(tx: &Transaction<'_>, snapshot: &ScheduleSnapshot) -> Result<(), ConversationStoreError> {
    let due_at = match snapshot.state {
        ScheduleState::Enabled => snapshot.next_due_utc,
        ScheduleState::Disabled => None,
        ScheduleState::Completed => snapshot.completed_at,
    }
    .map(crate::records::tasks::instant);
    crate::records::documents::put_document_current(
        tx,
        snapshot.id.conversation_id.as_str(),
        SCHEDULE_KIND,
        &schedule_key(snapshot.id.ordinal),
        None,
        due_at.as_deref(),
        &encode(snapshot, "schedule")?,
    )
}

/// Read one schedule, or `None` when it was never created or has been deleted
/// or pruned.
fn read(
    connection: &Connection,
    conversation: &ConversationId,
    ordinal: u64,
) -> Result<Option<ScheduleSnapshot>, ConversationStoreError> {
    if ordinal > i64::MAX as u64 {
        return Ok(None);
    }
    crate::records::documents::read_document(
        connection,
        conversation.as_str(),
        SCHEDULE_KIND,
        &schedule_key(ordinal),
    )?
    .map(|document| decode(&document.content, "schedule"))
    .transpose()
}

/// The schedules after one ordinal, in ordinal order, at most `limit`.
fn list(
    connection: &Connection,
    conversation: &ConversationId,
    after_ordinal: u64,
    limit: u32,
) -> Result<Vec<ScheduleSnapshot>, ConversationStoreError> {
    if !(1..=100).contains(&limit) || after_ordinal > i64::MAX as u64 {
        return Err(ConversationStoreError::ResourceBoundExceeded(
            "schedule page must contain 1–100 rows".into(),
        ));
    }
    let mut statement = connection
        .prepare_cached(
            "SELECT content FROM addressed_revisions WHERE scope=(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind=?2 AND key>?3 ORDER BY key LIMIT ?4",
        )
        .map_err(sql)?;
    statement
        .query_map(
            params![
                conversation.as_str(),
                SCHEDULE_KIND,
                schedule_key(after_ordinal),
                limit
            ],
            |row| row.get::<_, String>(0),
        )
        .map_err(sql)?
        .map(|row| decode(&row.map_err(sql)?, "schedule"))
        .collect()
}

fn first_date(
    connection: &Connection,
    conversation: &ConversationId,
    state: &str,
) -> Result<Option<String>, ConversationStoreError> {
    connection
        .query_row(
            "SELECT due_at FROM document_revisions WHERE scope=(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind='schedule'
         AND json_extract(content,'$.state')=?2 AND due_at IS NOT NULL ORDER BY due_at,key LIMIT 1",
            params![conversation.as_str(), state],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql)
}

/// Delete completed schedules and the payloads of settled Workflow starts
/// that fell out of the retention window, and return how many items went away.
pub fn prune(
    tx: &Connection,
    conversation: &ConversationId,
    now: DateTime<Utc>,
) -> Result<usize, ConversationStoreError> {
    let cutoff = crate::records::tasks::instant(
        now.checked_sub_signed(Duration::days(30))
            .unwrap_or(DateTime::<Utc>::MIN_UTC),
    );
    let mut statement = tx.prepare_cached(
        "SELECT key FROM document_revisions WHERE scope=(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind='schedule' AND due_at IS NOT NULL
         AND json_extract(content,'$.state')='completed'
         AND (due_at<?2 OR key IN (SELECT key FROM document_revisions WHERE scope=(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind='schedule'
             AND due_at IS NOT NULL AND json_extract(content,'$.state')='completed'
             ORDER BY due_at DESC,key DESC LIMIT -1 OFFSET 200))"
    ).map_err(sql)?;
    let keys = statement
        .query_map(params![conversation.as_str(), cutoff], |row| {
            row.get::<_, String>(0)
        })
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    for key in &keys {
        crate::records::documents::delete_document(tx, conversation.as_str(), SCHEDULE_KIND, key)?;
    }
    let expired = "SELECT task_key FROM tasks WHERE conversation_id=(SELECT id FROM conversations WHERE key=?1) AND kind=?2 AND status='terminal' AND due_at IS NOT NULL AND (due_at<?3 OR task_key IN (SELECT task_key FROM tasks WHERE conversation_id=(SELECT id FROM conversations WHERE key=?1) AND kind=?2 AND status='terminal' AND due_at IS NOT NULL ORDER BY due_at DESC,task_key DESC LIMIT -1 OFFSET 200))";
    let mut statement = tx
        .prepare_cached(&format!("SELECT task_key FROM ({expired})"))
        .map_err(sql)?;
    let starts: Vec<String> = statement
        .query_map(
            params![
                conversation.as_str(),
                super::scheduled_workflow::START_KIND,
                cutoff
            ],
            |row| row.get::<_, String>(0),
        )
        .map_err(sql)?
        .collect::<Result<_, _>>()
        .map_err(sql)?;
    let mut removed = keys.len();
    for id in starts {
        removed += super::scheduled_workflow::prune_start(tx, conversation, &id)?;
    }
    Ok(removed)
}

/// One command receipt: the digest that committed and the result it produced.
/// `request_attempt_id` is the Human Attempt whose budget the first command
/// under this request identity spent; the store never rebinds it.
#[derive(serde::Serialize, serde::Deserialize)]
struct Receipt {
    digest: String,
    request_attempt_id: Option<String>,
    result: ScheduleCommandResult,
}

/// The submission channel of one command scope.
fn channel(scope: &str) -> String {
    format!("schedule:{scope}")
}

/// The receipt of one command, or `None` when that identity never committed.
fn receipt(
    connection: &Connection,
    conversation: &ConversationId,
    scope: &str,
    command_id: &str,
) -> Result<Option<Receipt>, ConversationStoreError> {
    crate::records::submissions::read_by_correlation(
        connection,
        conversation,
        &channel(scope),
        command_id,
    )?
    .map(|submission| decode::<Receipt>(&submission.record, "schedule command receipt"))
    .transpose()
}

fn command_digest(
    binding: &ScheduleBinding,
    command: &ScheduleCommand,
) -> Result<String, ConversationStoreError> {
    Ok(format!(
        "{:x}",
        Sha256::digest(encode(&(binding, &command.mutation), "schedule command")?.as_bytes())
    ))
}

fn command_scope(authority: &ScheduleCommandAuthority) -> Option<(String, Option<&str>)> {
    match authority {
        ScheduleCommandAuthority::RuntimeControl => Some(("runtime".to_owned(), None)),
        ScheduleCommandAuthority::HumanRequest {
            message_id,
            original_attempt_id,
        } => {
            let message = message_id.as_str();
            let attempt = original_attempt_id.as_str();
            (!message.is_empty()
                && !attempt.is_empty()
                && message.len() <= 512
                && attempt.len() <= 512)
                .then(|| (format!("human:{message}"), Some(attempt)))
        }
    }
}

fn command_input_error(
    conversation_id: &rustx_types::runtime::identity::ConversationId,
    binding: &ScheduleBinding,
    command: &ScheduleCommand,
) -> Option<&'static str> {
    if binding.conversation_id != *conversation_id
        || command.command_id.is_empty()
        || command.command_id.len() > 128
    {
        return Some("invalid command identity or destination");
    }
    if let ScheduleMutation::UpdateMetadata { title, .. } = &command.mutation
        && !bounded(title, "metadata")
    {
        return Some("invalid schedule title bounds");
    }
    if let ScheduleMutation::Create { title, text, .. }
    | ScheduleMutation::Update { title, text, .. } = &command.mutation
        && !bounded(title, text)
    {
        return Some("invalid title or reminder bounds");
    }
    if let ScheduleMutation::CreateWorkflow {
        title, arguments, ..
    }
    | ScheduleMutation::UpdateWorkflow {
        title, arguments, ..
    } = &command.mutation
        && (!bounded(title, "workflow")
            || serde_json::to_vec(arguments).map_or(true, |json| json.len() > 16384))
    {
        return Some("invalid Workflow title or argument bounds");
    }
    let timing = match &command.mutation {
        ScheduleMutation::Create { timing, .. }
        | ScheduleMutation::CreateWorkflow { timing, .. } => Some(timing),
        ScheduleMutation::UpdateMetadata { timing, .. }
        | ScheduleMutation::Update { timing, .. }
        | ScheduleMutation::UpdateWorkflow { timing, .. } => timing.as_ref(),
        _ => None,
    };
    if timing.is_some_and(|timing| !timing.input_bounded()) {
        return Some("Cron input exceeds native bounds");
    }
    None
}

#[allow(clippy::missing_errors_doc)]
impl SqliteConversationStore {
    pub fn schedule_model_command(
        &self,
        binding: &ScheduleBinding,
        command: &ScheduleCommand,
        clock: &dyn rustx_types::runtime::types::RuntimeClock,
        authority: &ScheduleCommandAuthority,
        contract: Option<&crate::workflow::scheduled::PinnedScheduledWorkflow>,
        cancellation: &rustx_types::runtime::cancellation::ExecutionCancellation,
    ) -> Result<ScheduleCommandResult, ConversationStoreError> {
        if !matches!(authority, ScheduleCommandAuthority::HumanRequest { .. }) {
            return Ok(invalid("model Schedule control has no Human request"));
        }
        self.schedule_command_impl(
            binding,
            command,
            clock,
            authority,
            contract,
            Some(cancellation),
        )
    }
    pub fn schedule_command_receipt(
        &self,
        binding: &ScheduleBinding,
        command: &ScheduleCommand,
        authority: &ScheduleCommandAuthority,
    ) -> Result<Option<ScheduleCommandResult>, ConversationStoreError> {
        if let Some(reason) = command_input_error(&self.conversation_id, binding, command) {
            return Ok(Some(invalid(reason)));
        }
        let Some((scope, attempt)) = command_scope(authority) else {
            return Ok(Some(invalid("invalid native request identity")));
        };
        let digest = command_digest(binding, command)?;
        let saved = receipt(
            &*self.lock()?,
            &self.conversation_id,
            &scope,
            &command.command_id,
        )?;
        Ok(saved.map(|saved| {
            if saved.digest == digest && saved.request_attempt_id.as_deref() == attempt {
                saved.result
            } else {
                invalid("command identity conflicts with its committed input or request binding")
            }
        }))
    }

    pub fn schedule_command(
        &self,
        binding: &ScheduleBinding,
        command: &ScheduleCommand,
        clock: &dyn rustx_types::runtime::types::RuntimeClock,
        authority: &ScheduleCommandAuthority,
    ) -> Result<ScheduleCommandResult, ConversationStoreError> {
        self.schedule_command_impl(binding, command, clock, authority, None, None)
    }
    pub fn schedule_workflow_command(
        &self,
        binding: &ScheduleBinding,
        command: &ScheduleCommand,
        clock: &dyn rustx_types::runtime::types::RuntimeClock,
        authority: &ScheduleCommandAuthority,
        contract: &crate::workflow::scheduled::PinnedScheduledWorkflow,
    ) -> Result<ScheduleCommandResult, ConversationStoreError> {
        self.schedule_command_impl(binding, command, clock, authority, Some(contract), None)
    }
    pub fn schedule_get(
        &self,
        id: &ScheduleId,
    ) -> Result<Option<ScheduleSnapshot>, ConversationStoreError> {
        if id.conversation_id != self.conversation_id {
            return Ok(None);
        }
        read(&*self.lock()?, &self.conversation_id, id.ordinal)
    }
    pub fn schedule_list(
        &self,
        after_ordinal: u64,
        limit: u32,
    ) -> Result<Vec<ScheduleSnapshot>, ConversationStoreError> {
        list(&*self.lock()?, &self.conversation_id, after_ordinal, limit)
    }
    pub fn schedule_due_page(
        &self,
        now: DateTime<Utc>,
        after: Option<&crate::scheduler::ScheduleDueCursor>,
    ) -> Result<crate::scheduler::ScheduleDuePage, ConversationStoreError> {
        let mut connection = self.lock()?;
        let tx = connection.transaction().map_err(sql)?;
        let generation = control(&tx, &self.conversation_id)?.generation;
        // The cursor is the stored instant, so the seek is an index range; the
        // exact instant is read from the record.
        let after_due = after.map_or(String::new(), |cursor| {
            crate::records::tasks::instant(cursor.due_utc)
        });
        let after_key = after.map_or(String::new(), |cursor| schedule_key(cursor.ordinal));
        let mut statement = tx
            .prepare_cached(
                "SELECT key, json_extract(content,'$.revision'), due_at FROM document_revisions
                 WHERE scope=(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind='schedule' AND json_extract(content,'$.state')='enabled'
                   AND due_at<=?2 AND (due_at,key)>(?3,?4)
                 ORDER BY due_at,key LIMIT 64",
            )
            .map_err(sql)?;
        let candidates = statement
            .query_map(
                params![
                    self.conversation_id.as_str(),
                    crate::records::tasks::instant(now),
                    after_due,
                    after_key
                ],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, u64>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .map_err(sql)?
            .map(|row| {
                let (id, revision, due) = row.map_err(sql)?;
                Ok(crate::scheduler::ScheduleCandidate {
                    id: ScheduleId {
                        conversation_id: self.conversation_id.clone(),
                        ordinal: ordinal_of(&id)?,
                    },
                    revision,
                    due_utc: crate::records::tasks::instant_at(&due)?,
                })
            })
            .collect::<Result<Vec<_>, ConversationStoreError>>()?;
        let next = (candidates.len() == 64).then(|| {
            let last = candidates.last().expect("full due page");
            crate::scheduler::ScheduleDueCursor {
                due_utc: last.due_utc,
                ordinal: last.id.ordinal,
            }
        });
        Ok(crate::scheduler::ScheduleDuePage {
            generation,
            candidates,
            next,
        })
    }
    pub fn prune_schedules(
        &self,
        clock: &dyn rustx_types::runtime::types::RuntimeClock,
    ) -> Result<(usize, u64), ConversationStoreError> {
        let conversation = self.conversation_id.clone();
        let now = clock.now();
        self.write_batch(move |tx| {
            let removed = prune(tx, &conversation, now)?;
            if removed > 0 {
                advance_generation(tx, &conversation)?;
            }
            let generation = control(tx, &conversation)?.generation;
            Ok((removed, generation))
        })
    }
    #[allow(clippy::too_many_lines)] // Keep the complete native transaction and its commit frontier together.
    pub fn schedule_summary(&self) -> Result<ScheduleSummary, ConversationStoreError> {
        let mut connection = self.lock()?;
        let tx = connection.transaction().map_err(sql)?;
        let generation = control(&tx, &self.conversation_id)?.generation;
        let next_due = first_date(&tx, &self.conversation_id, "enabled")?;
        let enabled = tx
            .query_row(
                "SELECT count(*) FROM document_revisions WHERE scope=(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind='schedule'
             AND json_extract(content,'$.state')='enabled' AND due_at IS NOT NULL",
                [self.conversation_id.as_str()],
                |row| row.get(0),
            )
            .map_err(sql)?;
        let oldest = [
            first_date(&tx, &self.conversation_id, "completed")?,
            crate::records::tasks::read_earliest_task(
                &tx,
                &self.conversation_id,
                super::scheduled_workflow::START_KIND,
                crate::records::tasks::TERMINAL,
            )?
            .and_then(|task| task.due_at),
        ]
        .into_iter()
        .flatten()
        .min()
        .map(|instant| crate::records::tasks::instant_at(&instant))
        .transpose()?;
        let mut pending = Vec::new();
        let mut statement=tx.prepare("SELECT correlation,record FROM submissions WHERE conversation_id=(SELECT id FROM conversations WHERE key=?1) AND channel='inbound' AND status='queued' AND correlation GLOB 'scheduler:*' ORDER BY correlation LIMIT 256").map_err(sql)?;
        let rows = statement
            .query_map([self.conversation_id.as_str()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(sql)?;
        for row in rows {
            let (correlation, json) = row.map_err(sql)?;
            let mut parts = correlation.splitn(4, ':');
            if parts.next() != Some("scheduler") {
                continue;
            }
            let ordinal = parts
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| storage("invalid scheduled ordinal"))?;
            let admission_revision = parts
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| storage("invalid scheduled revision"))?;
            let occurrence_utc = DateTime::parse_from_rfc3339(
                parts
                    .next()
                    .ok_or_else(|| storage("missing scheduled time"))?,
            )
            .map_err(|e| storage(e.to_string()))?
            .with_timezone(&Utc);
            let trigger = ScheduleTriggerId {
                schedule_id: ScheduleId {
                    conversation_id: self.conversation_id.clone(),
                    ordinal,
                },
                admission_revision,
                occurrence_utc,
            };
            let message: UserMessageBlock = decode(&json, "scheduled pending")?;
            if message.id != trigger.message_id()
                || message.source != UserSource::Runtime
                || message.kind != InboundKind::Message
                || message.timestamp != Some(occurrence_utc)
            {
                return Err(storage("invalid scheduled native provenance"));
            }
            pending.push(trigger);
        }
        let mut ready = pending.clone();
        let starts = crate::records::tasks::read_open_tasks(
            &tx,
            &self.conversation_id,
            super::scheduled_workflow::START_KIND,
            256,
        )?;
        for task in starts {
            let head = super::scheduled_workflow::head_of(&task)?;
            if head.binding.conversation_id != self.conversation_id {
                return Err(storage("foreign Workflow trigger"));
            }
            if matches!(
                head.state,
                crate::workflow::scheduled::lifecycle::ScheduledWorkflowState::Accepted { .. }
            ) {
                ready.push(head.trigger_id.clone());
            }
            pending.push(head.trigger_id);
        }
        if pending.len() > 256 {
            return Err(storage("outstanding Scheduler target cap exceeded"));
        }
        Ok(ScheduleSummary {
            generation,
            next_due_utc: next_due
                .map(|v| crate::records::tasks::instant_at(&v))
                .transpose()?,
            enabled,
            oldest_completed_utc: oldest,
            pending,
            ready,
        })
    }
    #[allow(clippy::too_many_lines)] // Keep the complete native transaction and its commit frontier together.
    pub fn admit_scheduled_target(
        &self,
        id: &ScheduleId,
        expected_revision: u64,
        clock: &dyn rustx_types::runtime::types::RuntimeClock,
    ) -> Result<ScheduleAdmission, ConversationStoreError> {
        if id.conversation_id != self.conversation_id {
            return Ok(ScheduleAdmission::NotFound);
        }
        let store = self.clone();
        let ordinal = id.ordinal;
        let now = clock.now();
        let result = self.write_batch(move |tx| {
            let Some(mut snapshot) = read(tx, &store.conversation_id, ordinal)? else {
                return Ok(ScheduleAdmission::NotFound);
            };
            if snapshot.revision != expected_revision {
                return Ok(ScheduleAdmission::AlreadyAdvanced { current: snapshot });
            }
            let Some(due) = snapshot
                .next_due_utc
                .filter(|due| *due <= now && snapshot.state == ScheduleState::Enabled)
            else {
                return Ok(ScheduleAdmission::NotDue);
            };
            let prefix = format!("scheduler:{ordinal}:*");
            let outstanding: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM submissions WHERE conversation_id=(SELECT id FROM conversations WHERE key=?2) AND channel='inbound' AND status='queued' AND correlation GLOB 'scheduler:*' AND correlation GLOB ?1)
                        OR EXISTS(SELECT 1 FROM tasks WHERE conversation_id=(SELECT id FROM conversations WHERE key=?2) AND kind=?3 AND status<>'terminal'
                                  AND json_extract(record,'$.trigger_id.schedule_id.ordinal')=?4)",
                    params![prefix, store.conversation_id.as_str(), super::scheduled_workflow::START_KIND, ordinal],
                    |row| row.get(0),
                )
                .map_err(sql)?;
            if outstanding {
                return Ok(ScheduleAdmission::WaitingForTarget);
            }
            let count: u64 = tx
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM (SELECT 1 FROM submissions WHERE conversation_id=(SELECT id FROM conversations WHERE key=?1) AND channel='inbound' AND status='queued' AND correlation GLOB 'scheduler:*' LIMIT 256))
                          + (SELECT COUNT(*) FROM (SELECT 1 FROM tasks WHERE conversation_id=(SELECT id FROM conversations WHERE key=?1) AND kind=?2 AND status<>'terminal' LIMIT 256))",
                    params![store.conversation_id.as_str(), super::scheduled_workflow::START_KIND],
                    |row| row.get(0),
                )
                .map_err(sql)?;
            if count >= 256 {
                return Ok(ScheduleAdmission::SchedulerCapacity);
            }
            let (occurrence_utc, next) = match snapshot.spec.occurrence(due, now) {
                Ok(occurrence) => occurrence,
                Err(reason) => {
                    snapshot.state = ScheduleState::Disabled;
                    snapshot.revision = increment(snapshot.revision)?;
                    snapshot.last_failure = Some(reason.chars().take(256).collect());
                    save(tx, &snapshot)?;
                    advance_generation(tx, &store.conversation_id)?;
                    return Ok(ScheduleAdmission::Disabled { current: snapshot });
                }
            };
            let trigger_id = ScheduleTriggerId {
                schedule_id: ScheduleId { conversation_id: store.conversation_id.clone(), ordinal },
                admission_revision: expected_revision,
                occurrence_utc,
            };
            let (inbound, workflow) = match &snapshot.target {
                ScheduleTarget::ConversationInbound { text } => {
                    let inbound = super::inbox::accept_scheduled_inbound_tx(
                        &store,
                        tx,
                        InboundDraft {
                            message_id: Some(trigger_id.message_id()),
                            source: UserSource::Runtime,
                            kind: InboundKind::Message,
                            content: vec![UserContentBlock::Text(TextBlock {
                                text: format!(
                                    "Scheduled reminder ({occurrence_utc}):
    {text}"
                                ),
                            })],
                            timestamp: occurrence_utc,
                            correlation: Some(trigger_id.correlation()),
                        },
                    )?;
                    if inbound.retried {
                        return Err(storage(
                            "schedule revision points at an already admitted occurrence",
                        ));
                    }
                    (Some(inbound), None)
                }
                ScheduleTarget::Workflow { pinned, arguments } => {
                    let start = super::scheduled_workflow::accept_tx(
                        tx,
                        &store.conversation_id,
                        &snapshot.binding,
                        trigger_id.clone(),
                        pinned,
                        arguments,
                        now,
                    )?;
                    (None, Some(start))
                }
            };
            snapshot.revision = increment(snapshot.revision)?;
            snapshot.next_due_utc = next;
            snapshot.last_failure = None;
            let target = if let Some(inbound) = &inbound {
                ScheduledTargetReceipt::ConversationInbound {
                    message_id: inbound.message_id.clone(),
                    sequence: inbound.sequence,
                }
            } else {
                let start = workflow.as_ref().expect("closed native target");
                ScheduledTargetReceipt::Workflow {
                    start_id: start.id.clone(),
                    run_id: start.run_id.clone(),
                }
            };
            snapshot.last_trigger = Some(ScheduleTriggerReceipt {
                trigger_id,
                accepted_at: now,
                target,
            });
            if next.is_none() {
                snapshot.state = ScheduleState::Completed;
                snapshot.completed_at = Some(now);
                snapshot.completion_reason = Some(snapshot.spec.completion_reason());
            }
            save(tx, &snapshot)?;
            advance_generation(tx, &store.conversation_id)?;
            prune(tx, &store.conversation_id, now)?;
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&store.fail_accept_remaining) {
                return Err(storage("fault injected: scheduled admission commit"));
            }
            crate::process_death::reach("before:admit_scheduled_target");
            if let Some(inbound) = inbound {
                Ok(ScheduleAdmission::Admitted {
                    snapshot,
                    inbound: Box::new(inbound),
                })
            } else {
                Ok(ScheduleAdmission::WorkflowAdmitted {
                    snapshot,
                    start: Box::new(workflow.expect("closed native target")),
                })
            }
        })?;
        if matches!(
            result,
            ScheduleAdmission::Admitted { .. } | ScheduleAdmission::WorkflowAdmitted { .. }
        ) {
            crate::process_death::reach("after:admit_scheduled_target");
        }
        Ok(result)
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the closed create inputs plus the counters it advances"
)]
fn create_schedule(
    tx: &Transaction<'_>,
    binding: &ScheduleBinding,
    conversation: &ConversationId,
    counters: &mut Control,
    title: &str,
    target: ScheduleTarget,
    timing: &ScheduleTiming,
    now: DateTime<Utc>,
) -> Result<ScheduleCommandResult, ConversationStoreError> {
    if !bounded(title, "target") {
        return Ok(invalid(
            "title must contain 1–120 characters; text must contain 1–16384 bytes",
        ));
    }
    let (spec, next_due) = match timing.resolve(now) {
        Ok(spec) => spec,
        Err(reason) => return Ok(invalid(reason)),
    };
    let live: u64 = tx
        .query_row(
            "SELECT count(*) FROM document_revisions WHERE scope=(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind='schedule'
         AND json_extract(content,'$.state')<>'completed'",
            [conversation.as_str()],
            |row| row.get(0),
        )
        .map_err(sql)?;
    if live >= 256 {
        return Ok(ScheduleCommandResult::Capacity);
    }
    // Ordinals are never reused: the counter only moves forward. Both counters
    // are persisted once, with the command's generation, by the caller.
    let ordinal = increment(counters.next_ordinal)?;
    counters.next_ordinal = ordinal;
    let snapshot = ScheduleSnapshot {
        id: ScheduleId {
            conversation_id: binding.conversation_id.clone(),
            ordinal,
        },
        binding: binding.clone(),
        revision: 1,
        title: title.to_owned(),
        target,
        next_due_utc: Some(next_due),
        spec,
        state: ScheduleState::Enabled,
        last_trigger: None,
        completed_at: None,
        completion_reason: None,
        last_failure: None,
    };
    save(tx, &snapshot)?;
    Ok(ScheduleCommandResult::Applied {
        receipt: (&snapshot).into(),
    })
}

#[allow(clippy::too_many_lines)] // Keep the complete native transaction and its commit frontier together.
fn apply_command(
    tx: &Transaction<'_>,
    binding: &ScheduleBinding,
    conversation: &ConversationId,
    counters: &mut Control,
    mutation: &ScheduleMutation,
    now: DateTime<Utc>,
    prepared: Option<&crate::workflow::scheduled::PinnedScheduledWorkflow>,
) -> Result<ScheduleCommandResult, ConversationStoreError> {
    if let ScheduleMutation::Create {
        title,
        text,
        timing,
    } = mutation
    {
        return create_schedule(
            tx,
            binding,
            conversation,
            counters,
            title,
            ScheduleTarget::ConversationInbound { text: text.clone() },
            timing,
            now,
        );
    }
    if let ScheduleMutation::CreateWorkflow {
        title,
        workflow_id,
        arguments,
        timing,
    } = mutation
    {
        let Some(pinned) = prepared
            .filter(|pin| pin.binding == *binding && pin.definition.workflow_id == *workflow_id)
        else {
            return Ok(invalid("Workflow target requires native preparation"));
        };
        return create_schedule(
            tx,
            binding,
            conversation,
            counters,
            title,
            ScheduleTarget::Workflow {
                pinned: Box::new(pinned.clone()),
                arguments: arguments.clone(),
            },
            timing,
            now,
        );
    }
    let (id, expected_revision) = match mutation {
        ScheduleMutation::UpdateMetadata {
            id,
            expected_revision,
            ..
        }
        | ScheduleMutation::Update {
            id,
            expected_revision,
            ..
        }
        | ScheduleMutation::UpdateWorkflow {
            id,
            expected_revision,
            ..
        }
        | ScheduleMutation::SetEnabled {
            id,
            expected_revision,
            ..
        }
        | ScheduleMutation::Delete {
            id,
            expected_revision,
        } => (id, *expected_revision),

        ScheduleMutation::Create { .. } | ScheduleMutation::CreateWorkflow { .. } => unreachable!(),
    };
    if id.conversation_id != binding.conversation_id {
        return Ok(invalid("schedule belongs to another conversation"));
    }
    let Some(mut snapshot) = read(tx, conversation, id.ordinal)? else {
        return Ok(ScheduleCommandResult::NotFound);
    };
    if snapshot.binding != *binding {
        return Ok(invalid("schedule belongs to another Session/node"));
    }
    if snapshot.revision != expected_revision {
        return Ok(ScheduleCommandResult::Conflict {
            current: Box::new(snapshot),
        });
    }
    if let ScheduleMutation::Delete { .. } = mutation {
        crate::records::documents::delete_document(
            tx,
            conversation.as_str(),
            SCHEDULE_KIND,
            &schedule_key(id.ordinal),
        )?;
        return Ok(ScheduleCommandResult::Deleted {
            id: id.clone(),
            revision: increment(snapshot.revision)?,
            request_budget: None,
        });
    }
    if snapshot.state == ScheduleState::Completed {
        return Ok(invalid(
            "completed schedules are terminal; create a new schedule",
        ));
    }
    let old = snapshot.clone();
    match mutation {
        ScheduleMutation::UpdateMetadata { title, .. } => {
            snapshot.title.clone_from(title);
        }
        ScheduleMutation::Update { title, text, .. } => {
            if !bounded(title, text) {
                return Ok(invalid("invalid title or reminder bounds"));
            }
            snapshot.title.clone_from(title);
            if !matches!(snapshot.target, ScheduleTarget::ConversationInbound { .. }) {
                return Ok(invalid("Workflow target needs an explicit Workflow update"));
            }
            snapshot.target = ScheduleTarget::ConversationInbound { text: text.clone() };
        }
        ScheduleMutation::UpdateWorkflow {
            title,
            workflow_id,
            arguments,
            ..
        } => {
            let Some(pinned) = prepared.filter(|pin| {
                pin.binding == *binding && pin.definition.workflow_id == *workflow_id
            }) else {
                return Ok(invalid("Workflow update requires native preparation"));
            };
            snapshot.title.clone_from(title);
            snapshot.target = ScheduleTarget::Workflow {
                pinned: Box::new(pinned.clone()),
                arguments: arguments.clone(),
            };
        }
        ScheduleMutation::SetEnabled { enabled, .. } => {
            snapshot.state = if *enabled {
                ScheduleState::Enabled
            } else {
                ScheduleState::Disabled
            };
        }
        _ => unreachable!(),
    }
    let timing = match mutation {
        ScheduleMutation::UpdateMetadata { timing, .. }
        | ScheduleMutation::Update { timing, .. }
        | ScheduleMutation::UpdateWorkflow { timing, .. } => timing.as_ref(),
        _ => None,
    };
    if let Some(timing) = timing {
        let (spec, next_due) = match timing.resolve(now) {
            Ok(value) => value,
            Err(reason) => return Ok(invalid(reason)),
        };
        snapshot.spec = spec;
        snapshot.next_due_utc = Some(next_due);
        snapshot.last_failure = None;
    }
    if snapshot != old {
        snapshot.revision = increment(snapshot.revision)?;
        save(tx, &snapshot)?;
    }
    Ok(ScheduleCommandResult::Applied {
        receipt: (&snapshot).into(),
    })
}

impl SqliteConversationStore {
    #[allow(clippy::too_many_lines)] // Keep the complete native transaction and its commit frontier together.
    fn schedule_command_impl(
        &self,
        binding: &ScheduleBinding,
        command: &ScheduleCommand,
        clock: &dyn rustx_types::runtime::types::RuntimeClock,
        authority: &ScheduleCommandAuthority,
        prepared: Option<&crate::workflow::scheduled::PinnedScheduledWorkflow>,
        cancellation: Option<&rustx_types::runtime::cancellation::ExecutionCancellation>,
    ) -> Result<ScheduleCommandResult, ConversationStoreError> {
        if let Some(reason) = command_input_error(&self.conversation_id, binding, command) {
            return Ok(invalid(reason));
        }
        let digest = command_digest(binding, command)?;
        let conversation = self.conversation_id.clone();
        let binding = binding.clone();
        let command = command.clone();
        let authority = authority.clone();
        let prepared = prepared.cloned();
        let cancellation = cancellation.cloned();
        let now = clock.now();
        self.write_batch_if(true, move |tx| {
            let binding = &binding;
            let authority = &authority;
            let prepared = prepared.as_ref();
            let cancellation = cancellation.as_ref();
            let Some((scope, attempt)) = command_scope(authority) else {
                return Ok(Some(invalid("request identity exceeds native bounds")));
            };
            let conversation = &conversation;
            if let Some(saved) = receipt(tx, conversation, &scope, &command.command_id)? {
                return if saved.digest == digest && saved.request_attempt_id.as_deref() == attempt {
                    Ok(Some(saved.result))
                } else {
                    Ok(Some(invalid(
                        "command identity conflicts with its committed input or request binding",
                    )))
                };
            }
            let used = if let Some(attempt) = attempt {
                // The channel's first receipt is the request's original Attempt,
                // and its receipt count is the budget already spent.
                let receipts = crate::records::submissions::read_submissions(
                    tx,
                    conversation,
                    &channel(&scope),
                    None,
                    9,
                )?;
                if let Some(original) = receipts.first() {
                    let original: Receipt = decode(&original.record, "schedule command receipt")?;
                    if original.request_attempt_id.as_deref() != Some(attempt) {
                        return Ok(Some(invalid(
                            "Human request original Attempt binding conflicts",
                        )));
                    }
                }
                u8::try_from(receipts.len())
                    .ok()
                    .filter(|count| *count <= SCHEDULE_REQUEST_MUTATION_LIMIT)
                    .ok_or_else(|| storage("invalid native request receipt count"))?
            } else {
                0
            };
            if cancellation.is_some_and(
                rustx_types::runtime::cancellation::ExecutionCancellation::is_cancelled,
            ) {
                return Err(ConversationStoreError::OperationCancelled);
            }
            let mut counters = control(tx, conversation)?;
            let before = tx.total_changes();
            let mut result = apply_command(
                tx,
                binding,
                conversation,
                &mut counters,
                &command.mutation,
                now,
                prepared,
            )?;
            let changed = tx.total_changes() != before;
            if changed && attempt.is_some() && used >= SCHEDULE_REQUEST_MUTATION_LIMIT {
                return Ok(None);
            }
            if let ScheduleCommandAuthority::HumanRequest {
                message_id,
                original_attempt_id,
            } = authority
            {
                let budget = ScheduleRequestBudget {
                    human_message_id: message_id.clone(),
                    original_attempt_id: original_attempt_id.clone(),
                    mutations_used: used + u8::from(changed),
                    mutation_limit: SCHEDULE_REQUEST_MUTATION_LIMIT,
                };
                match &mut result {
                    ScheduleCommandResult::Applied { receipt } => {
                        receipt.request_budget = Some(budget);
                    }
                    ScheduleCommandResult::Deleted { request_budget, .. } => {
                        *request_budget = Some(budget);
                    }
                    _ => {}
                }
            }
            if cancellation.is_some_and(
                rustx_types::runtime::cancellation::ExecutionCancellation::is_cancelled,
            ) {
                return Err(ConversationStoreError::OperationCancelled);
            }
            if changed {
                // One counter write: the ordinal this command allocated and the
                // generation that invalidates every stale summary and due page.
                counters.generation = increment(counters.generation)?;
                put_control(tx, conversation, &counters)?;
                prune(tx, conversation, now)?;
                crate::records::submissions::put_submission(
                    tx,
                    conversation,
                    &channel(&scope),
                    Some(&command.command_id),
                    crate::records::submissions::DONE,
                    &Receipt {
                        digest,
                        request_attempt_id: attempt.map(str::to_owned),
                        result: result.clone(),
                    },
                )?;
            }
            Ok(Some(result))
        })
        .map(|result| result.unwrap_or(ScheduleCommandResult::MutationBudgetExhausted))
    }
}

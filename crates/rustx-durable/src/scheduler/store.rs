//! One SQLite owner per `ProductRoot`. No Conversation owns a definition or command receipt.
use super::{
    AdmissionReceipt, LastDelivery, ScheduleAction, ScheduleBinding, ScheduleClaim,
    ScheduleCommand, ScheduleCommandAuthority, ScheduleCommandResult, ScheduleContext,
    ScheduleFailure, ScheduleId, ScheduleKind, ScheduleList, ScheduleMutation, SchedulePayload,
    SchedulePreparation, ScheduleStatus, ScheduleTarget, ScheduleTriggerId, ScheduleValue,
    SessionTarget,
};
use crate::workflow::scheduled::PinnedScheduledWorkflow;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use rustx_types::runtime::cancellation::ExecutionCancellation;
use rustx_types::runtime::identity::SessionId;
use rustx_types::runtime::types::RuntimeClock;
use rustx_types::scheduler::rrule::RRule;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

mod dispatch;
mod payload;
use super::content::WorkflowDescriptor;
use payload::StoredPayload;

#[derive(Debug, thiserror::Error)]
pub enum SchedulerStoreError {
    #[error("Scheduler storage: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("Scheduler record: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Invalid(String),
    #[error(
        "Unsupported scheduled Workflow contract. Recreate the schedule with seconds-based limits."
    )]
    UnsupportedWorkflow,
    #[error("Missing or corrupt scheduler content")]
    CorruptContent,
    #[error("Schedule mutation cancelled before commit")]
    Cancelled,
}
use SchedulerStoreError::Invalid;
type Result<T> = std::result::Result<T, SchedulerStoreError>;

#[derive(Debug)]
pub struct SchedulerStore {
    connection: Mutex<Connection>,
    catalog_changed: tokio::sync::watch::Sender<()>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Definition {
    id: ScheduleId,
    revision: u64,
    title: String,
    rrule: String,
    timezone: String,
    context: ScheduleContext,
    target: ScheduleTarget,
    payload: StoredPayload,
    active: bool,
    next: Option<DateTime<Utc>>,
    last_claimed: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
    last_delivery: Option<LastDelivery>,
    last_error: Option<ScheduleFailure>,
}

impl Definition {
    fn value(&self) -> Result<ScheduleValue> {
        let (prompt, prompt_ref, workflow_id, workflow_arguments, pinned_workflow_version) =
            match &self.payload {
                StoredPayload::Prompt { prompt } => (Some(prompt.clone()), None, None, None, None),
                StoredPayload::FrozenPrompt { reference } => {
                    (None, Some(reference.clone()), None, None, None)
                }
                StoredPayload::Workflow { pinned, arguments } => (
                    None,
                    None,
                    Some(pinned.definition.workflow_id.clone()),
                    Some(arguments.clone()),
                    Some(pinned.definition.program_digest.clone()),
                ),
            };
        let status = if self.active {
            ScheduleStatus::Active
        } else if self.next.is_none()
            && self
                .last_error
                .as_ref()
                .is_none_or(|error| error.code != "missing_target")
        {
            ScheduleStatus::Ended
        } else {
            ScheduleStatus::Paused
        };
        let zone = self
            .timezone
            .parse::<chrono_tz::Tz>()
            .map_err(|e| Invalid(e.to_string()))?;
        let scheduled_at = self.next.filter(|_| self.active);
        Ok(ScheduleValue {
            id: self.id.clone(),
            revision: self.revision,
            title: self.title.clone(),
            kind: ScheduleKind::Rrule,
            rrule: self.rrule.clone(),
            prompt,
            prompt_ref,
            workflow_id,
            workflow_arguments,
            pinned_workflow_version,
            target: self.target.clone(),
            status,
            scheduled_at,
            scheduled_at_local: scheduled_at.map(|time| time.with_timezone(&zone).to_rfc3339()),
            timezone: self.timezone.clone(),
            updated_at: self.updated_at,
            last_delivery: self.last_delivery.clone(),
            last_error: self.last_error.clone(),
        })
    }

    fn apply_patch(
        &mut self,
        edit: &super::ScheduleEdit,
        context: &ScheduleContext,
        payload: Option<StoredPayload>,
        now: DateTime<Utc>,
        cancellation: Option<&ExecutionCancellation>,
    ) -> Result<()> {
        if let Some(title) = &edit.title {
            self.title.clone_from(title);
        }
        if let Some(selection) = edit.target {
            self.target = target(context, selection);
            self.context = context.clone();
            self.last_error = None;
        }
        if let Some(payload) = payload {
            self.payload = payload;
        }
        if let Some(expression) = &edit.rrule {
            let (zone, next) = rule(
                expression,
                self.last_claimed.map_or(now, |at| at.max(now)),
                cancellation,
            )?;
            self.rrule.clone_from(expression);
            self.timezone = zone;
            if self.next.is_none() {
                self.active = true;
            }
            self.next = Some(next);
            if self
                .last_error
                .as_ref()
                .is_some_and(|e| e.code == "missing_target")
            {
                self.active = false;
            } else if self
                .last_error
                .as_ref()
                .is_some_and(|e| e.code == "recurrence_error")
            {
                self.last_error = None;
            }
        }
        Ok(())
    }

    fn advance(&mut self, now: DateTime<Utc>) -> Result<()> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| Invalid("Schedule revision exhausted".into()))?;
        self.updated_at = now;
        Ok(())
    }

    fn save(&self, tx: &Connection) -> Result<()> {
        let due = self
            .next
            .filter(|_| self.active)
            .map(|time| time.timestamp());
        let search = match &self.payload {
            StoredPayload::Prompt { prompt } => prompt.clone(),
            StoredPayload::FrozenPrompt { .. } => String::new(),
            StoredPayload::Workflow { pinned, arguments } => {
                format!("{} {arguments}", pinned.definition.workflow_id)
            }
        };
        let search = format!(
            "{} {} {search}",
            self.title,
            self.target.session_id().map_or("", SessionId::as_str)
        )
        .to_lowercase();
        tx.execute("INSERT INTO definitions(id, active, due, session, search, record) VALUES (?1,?2,?3,?4,?5,?6)
            ON CONFLICT(id) DO UPDATE SET active=excluded.active, due=excluded.due, session=excluded.session, search=excluded.search, record=excluded.record",
            params![self.id.0, self.active, due, self.target.session_id().map(SessionId::as_str), search, serde_json::to_string(self)?])?;
        Ok(())
    }
}

fn read(connection: &Connection, id: &ScheduleId) -> Result<Option<Definition>> {
    let record: Option<String> = connection
        .query_row(
            "SELECT record FROM definitions WHERE id=?1",
            [&id.0],
            |row| row.get(0),
        )
        .optional()?;
    record
        .map(|record| serde_json::from_str(&record))
        .transpose()
        .map_err(Into::into)
}

fn target(context: &ScheduleContext, selection: SessionTarget) -> ScheduleTarget {
    match selection {
        SessionTarget::ThisSession => ScheduleTarget::Session {
            session_id: context.binding.session_id.clone(),
        },
        SessionTarget::NewOnce => ScheduleTarget::NewOnce {
            session_id: SessionId::generate(),
        },
        SessionTarget::New => ScheduleTarget::New,
    }
}

fn invalid(reason: impl Into<String>) -> ScheduleCommandResult {
    ScheduleCommandResult::Invalid {
        reason: reason.into(),
    }
}

struct Request {
    scope: String,
    attempt: String,
    digest: String,
}
impl Request {
    fn new(
        binding: &ScheduleBinding,
        command: &ScheduleCommand,
        authority: &ScheduleCommandAuthority,
    ) -> Result<Self> {
        if command.command_id.trim().is_empty() || command.command_id.len() > 128 {
            return Err(Invalid("Invalid schedule command identity".into()));
        }
        let (scope, attempt) = match authority {
            ScheduleCommandAuthority::RuntimeControl => ("runtime".into(), String::new()),
            ScheduleCommandAuthority::HumanRequest {
                message_id,
                original_attempt_id,
            } => {
                let message = message_id.as_str();
                let attempt = original_attempt_id.as_str();
                if message.is_empty()
                    || attempt.is_empty()
                    || message.len() > 512
                    || attempt.len() > 512
                {
                    return Err(Invalid("Invalid scheduling request identity".into()));
                }
                (
                    format!("human:{}:{message}", binding.conversation_id),
                    attempt.to_owned(),
                )
            }
        };
        let digest = blake3::hash(&serde_json::to_vec(&(binding, &command.mutation))?).to_string();
        Ok(Self {
            scope,
            attempt,
            digest,
        })
    }
    fn receipt(
        &self,
        tx: &Connection,
        command: &ScheduleCommand,
    ) -> Result<Option<ScheduleCommandResult>> {
        if !self.attempt.is_empty()
            && tx
                .query_row(
                    "SELECT attempt FROM commands WHERE scope=?1 LIMIT 1",
                    [&self.scope],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
                .is_some_and(|attempt| attempt != self.attempt)
        {
            return Ok(Some(invalid(
                "Human request original Attempt binding conflicts",
            )));
        }
        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT digest, result FROM commands WHERE scope=?1 AND id=?2",
                params![self.scope, command.command_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match row {
            Some((digest, result)) if digest == self.digest => {
                Ok(Some(serde_json::from_str(&result)?))
            }
            Some(_) => Ok(Some(invalid(
                "Schedule command identity conflicts with its committed input",
            ))),
            None => Ok(None),
        }
    }
}

fn check_revision(
    tx: &Connection,
    command: &ScheduleCommand,
) -> Result<std::result::Result<Option<Definition>, ScheduleCommandResult>> {
    let ScheduleMutation::Edit(edit) = &command.mutation else {
        return Ok(Ok(None));
    };
    let Some(current) = read(tx, &edit.id)? else {
        return Ok(Err(ScheduleCommandResult::NotFound));
    };
    if current.revision != edit.revision {
        return Ok(Err(ScheduleCommandResult::Conflict {
            current: Box::new(current.value()?),
        }));
    }
    let patch = edit.title.is_some()
        || edit.rrule.is_some()
        || edit.target.is_some()
        || edit.active.is_some()
        || edit.prompt.is_some()
        || edit.workflow_id.is_some()
        || edit.workflow_arguments.is_some();
    if patch != (edit.action == ScheduleAction::Update) {
        return Ok(Err(invalid(
            "Update requires a patch and delete forbids patches",
        )));
    }
    Ok(Ok(Some(current)))
}

fn preparation(
    tx: &Connection,
    command: &ScheduleCommand,
    current: Option<&Definition>,
) -> Result<SchedulePreparation> {
    let (title, prompt, workflow, arguments) = match &command.mutation {
        ScheduleMutation::Create(create) => (
            Some(&create.title),
            &create.prompt,
            &create.workflow_id,
            &create.workflow_arguments,
        ),
        ScheduleMutation::Edit(edit) => (
            edit.title.as_ref(),
            &edit.prompt,
            &edit.workflow_id,
            &edit.workflow_arguments,
        ),
    };
    if title.is_some_and(|v| v.trim().is_empty())
        || prompt.as_ref().is_some_and(|v| v.trim().is_empty())
        || workflow
            .as_ref()
            .is_some_and(|id| id.to_string().trim().is_empty())
    {
        return Ok(SchedulePreparation::Return(invalid(
            "Schedule title, prompt and Workflow ID must be nonempty",
        )));
    }
    if (prompt.is_some() && (workflow.is_some() || arguments.is_some()))
        || (current.is_none() && prompt.is_none() && workflow.is_none())
    {
        return Ok(SchedulePreparation::Return(invalid(
            "Specify exactly one prompt or workflow_id. Only Workflows accept workflow_arguments",
        )));
    }
    if let Some(id) = workflow {
        return Ok(SchedulePreparation::Resolve {
            id: id.clone(),
            arguments: arguments.clone().unwrap_or_else(|| serde_json::json!({})),
        });
    }
    if let Some(arguments) = arguments {
        let Some(StoredPayload::Workflow { pinned, .. }) = current.map(|current| &current.payload)
        else {
            return Ok(SchedulePreparation::Return(invalid(
                "workflow_arguments requires an existing Workflow",
            )));
        };
        return Ok(SchedulePreparation::Revalidate {
            pinned: Box::new(pinned.load(tx, "workflow")?),
            arguments: arguments.clone(),
        });
    }
    Ok(SchedulePreparation::Ready)
}

fn rule(
    expression: &str,
    after: DateTime<Utc>,
    cancellation: Option<&ExecutionCancellation>,
) -> Result<(String, DateTime<Utc>)> {
    let rule = RRule::parse(expression).map_err(Invalid)?;
    let next = rule
        .next_after_cancellable(after, || {
            cancellation.is_some_and(ExecutionCancellation::is_cancelled)
        })
        .map_err(Invalid)?
        .ok_or_else(|| Invalid("no_future_trigger".into()))?;
    Ok((rule.timezone().to_owned(), next))
}

fn apply(
    tx: &Connection,
    context: &ScheduleContext,
    command: &ScheduleCommand,
    now: DateTime<Utc>,
    prepared: Option<&PinnedScheduledWorkflow>,
    cancellation: Option<&ExecutionCancellation>,
) -> Result<ScheduleCommandResult> {
    let current = match check_revision(tx, command)? {
        Ok(current) => current,
        Err(result) => return Ok(result),
    };
    let payload = match preparation(tx, command, current.as_ref())? {
        SchedulePreparation::Return(result) => return Ok(result),
        SchedulePreparation::Ready => match &command.mutation {
            ScheduleMutation::Create(create) => create.prompt.as_deref(),
            ScheduleMutation::Edit(edit) => edit.prompt.as_deref(),
        }
        .map(|prompt| StoredPayload::prompt(tx, prompt))
        .transpose()?,
        SchedulePreparation::Resolve { id, arguments } => {
            let Some(pin) = prepared.filter(|p| p.definition.workflow_id == id) else {
                return Ok(invalid("Workflow preparation required"));
            };
            Some(StoredPayload::Workflow {
                pinned: WorkflowDescriptor::publish(tx, "workflow", pin)?,
                arguments,
            })
        }
        SchedulePreparation::Revalidate { pinned, arguments } => {
            let Some(pin) = prepared else {
                return Ok(invalid("Workflow argument preparation required"));
            };
            let mut expected = *pinned;
            expected.arguments_digest.clone_from(&pin.arguments_digest);
            if pin != &expected {
                return Ok(invalid("Workflow arguments must use the existing pin"));
            }
            Some(StoredPayload::Workflow {
                pinned: WorkflowDescriptor::publish(tx, "workflow", pin)?,
                arguments,
            })
        }
    };
    let definition = match &command.mutation {
        ScheduleMutation::Create(create) => {
            let (timezone, next) = rule(&create.rrule, now, cancellation)?;
            let payload = payload.expect("validated schedule payload");
            Definition {
                id: ScheduleId(uuid::Uuid::now_v7().to_string()),
                revision: 1,
                title: create.title.clone(),
                rrule: create.rrule.clone(),
                timezone,
                context: context.clone(),
                target: target(context, create.target),
                payload,
                active: true,
                next: Some(next),
                last_claimed: None,
                updated_at: now,
                last_delivery: None,
                last_error: None,
            }
        }
        ScheduleMutation::Edit(edit) => {
            let mut current = current.expect("revision checked");
            if edit.action == ScheduleAction::Delete {
                tx.execute("DELETE FROM definitions WHERE id=?1", [&current.id.0])?;
                return Ok(ScheduleCommandResult::Deleted { id: current.id });
            }
            if edit.target.is_none()
                && edit.active == Some(true)
                && current
                    .last_error
                    .as_ref()
                    .is_some_and(|e| e.code == "missing_target")
            {
                return Ok(invalid("missing_target: set a new target to resume"));
            }
            current.apply_patch(edit, context, payload, now, cancellation)?;
            if let Some(active) = edit.active {
                if active && current.next.is_none() {
                    return Ok(invalid("no_future_trigger"));
                }
                current.active = active;
            }
            current.advance(now)?;
            current
        }
    };
    definition.save(tx)?;
    Ok(ScheduleCommandResult::Applied {
        receipt: Box::new(definition.value()?),
    })
}

#[allow(clippy::missing_errors_doc)]
impl SchedulerStore {
    /// The caller supplies the confined path inside its native `ProductRoot`.
    pub fn open(path: &Path) -> Result<Self> {
        let connection = Connection::open(path)?;
        connection.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
            CREATE TABLE IF NOT EXISTS definitions(
                id TEXT PRIMARY KEY, active INTEGER NOT NULL, due INTEGER, session TEXT, search TEXT NOT NULL, record TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS schedule_due ON definitions(active DESC, due, id);
            CREATE INDEX IF NOT EXISTS schedule_target ON definitions(session);
            CREATE INDEX IF NOT EXISTS schedule_fixed_target ON definitions(session)
                WHERE session IS NOT NULL AND record->>'$.last_error.code' IS NOT 'missing_target';
            CREATE TABLE IF NOT EXISTS commands(
                scope TEXT NOT NULL, id TEXT NOT NULL, attempt TEXT NOT NULL, digest TEXT NOT NULL, result TEXT NOT NULL, PRIMARY KEY(scope,id));
            CREATE TABLE IF NOT EXISTS dispatches(
                occurrence TEXT PRIMARY KEY, schedule TEXT NOT NULL, target TEXT NOT NULL, claim TEXT NOT NULL, receipt TEXT, error TEXT);
            CREATE INDEX IF NOT EXISTS dispatch_owner ON dispatches(schedule);
            CREATE INDEX IF NOT EXISTS dispatch_target ON dispatches(target);")?;
        connection.execute_batch(include_str!("pages.sql"))?;
        connection.create_scalar_function(
            "scheduler_lower",
            1,
            rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC
                | rusqlite::functions::FunctionFlags::SQLITE_UTF8,
            |ctx| Ok(ctx.get::<String>(0)?.to_lowercase()),
        )?;
        Ok(Self {
            connection: Mutex::new(connection),
            catalog_changed: tokio::sync::watch::channel(()).0,
        })
    }

    #[must_use]
    pub fn catalog_changed(&self) -> tokio::sync::watch::Sender<()> {
        self.catalog_changed.clone()
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>> {
        self.connection
            .lock()
            .map_err(|_| Invalid("Scheduler store unavailable".into()))
    }

    pub fn prompt_page(
        &self,
        id: &ScheduleId,
        revision: u64,
        ordinal: u32,
    ) -> Result<Option<Vec<u8>>> {
        let mut connection = self.lock()?;
        let tx = connection.transaction()?;
        let Some(definition) = read(&tx, id)? else {
            return Ok(None);
        };
        let StoredPayload::FrozenPrompt { reference } = definition.payload else {
            return Ok(None);
        };
        if definition.revision != revision {
            return Ok(None);
        }
        reference.prompt_page(&tx, ordinal).map(Some)
    }

    pub fn get(&self, id: &ScheduleId) -> Result<Option<ScheduleValue>> {
        read(&*self.lock()?, id)?
            .as_ref()
            .map(Definition::value)
            .transpose()
    }

    pub fn list(
        &self,
        active: Option<bool>,
        offset: u64,
        limit: u32,
        session: Option<&SessionId>,
        query: Option<&str>,
    ) -> Result<ScheduleList> {
        if limit == 0 {
            return Err(Invalid("Schedule limit must be positive".into()));
        }
        let mut connection = self.lock()?;
        let tx = connection.transaction()?;
        let query = query.unwrap_or_default().trim().to_lowercase();
        let session = session.map(SessionId::as_str);
        // Search frozen text only on demand. Reassemble before case folding so a
        // UTF-8 character or a match may cross a page boundary.
        let filter = "FROM definitions WHERE (?1 IS NULL OR active=?1) AND (?2 IS NULL OR session=?2)
            AND (instr(search,?3)>0 OR (record->>'$.payload.type'='frozen_prompt' AND instr(search || scheduler_lower(
                (SELECT coalesce(group_concat(body,'' ORDER BY ordinal),'') FROM scheduler_pages
                 WHERE owner='prompt' AND digest=definitions.record->>'$.payload.reference.blake3')),?3)>0))";
        let total = tx.query_row(
            &format!("SELECT count(*) {filter}"),
            params![active, session, query],
            |row| row.get(0),
        )?;
        let mut statement = tx.prepare(&format!(
            "SELECT record {filter} ORDER BY active DESC, due, id LIMIT ?4 OFFSET ?5"
        ))?;
        let rows = statement.query_map(
            params![active, session, query, limit, offset.min(total)],
            |row| row.get::<_, String>(0),
        )?;
        let items = rows
            .map(|row| serde_json::from_str::<Definition>(&row?)?.value())
            .collect::<Result<Vec<_>>>()?;
        Ok(ScheduleList {
            shown: items.len(),
            items,
            total,
            limit,
            offset,
        })
    }

    pub fn prepare(
        &self,
        binding: &ScheduleBinding,
        command: &ScheduleCommand,
        authority: &ScheduleCommandAuthority,
    ) -> Result<SchedulePreparation> {
        let request = Request::new(binding, command, authority)?;
        let mut connection = self.lock()?;
        let tx = connection.transaction()?;
        if let Some(result) = request.receipt(&tx, command)? {
            return Ok(SchedulePreparation::Return(result));
        }
        Ok(match check_revision(&tx, command)? {
            Ok(current) => preparation(&tx, command, current.as_ref())?,
            Err(result) => SchedulePreparation::Return(result),
        })
    }

    /// The immediate transaction serializes all edits, claims and command retries.
    pub fn command(
        &self,
        context: &ScheduleContext,
        command: &ScheduleCommand,
        clock: &dyn RuntimeClock,
        authority: &ScheduleCommandAuthority,
        prepared: Option<&PinnedScheduledWorkflow>,
        cancellation: Option<&ExecutionCancellation>,
    ) -> Result<ScheduleCommandResult> {
        let request = Request::new(&context.binding, command, authority)?;
        let mut connection = self.lock()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if cancellation.is_some_and(ExecutionCancellation::is_cancelled) {
            return Err(SchedulerStoreError::Cancelled);
        }
        if let Some(result) = request.receipt(&tx, command)? {
            return Ok(result);
        }
        let result = match apply(&tx, context, command, clock.now(), prepared, cancellation) {
            Err(Invalid(reason)) => return Ok(invalid(reason)),
            result => result?,
        };
        if matches!(
            result,
            ScheduleCommandResult::Applied { .. } | ScheduleCommandResult::Deleted { .. }
        ) {
            tx.execute(
                "INSERT INTO commands(scope,id,attempt,digest,result) VALUES (?1,?2,?3,?4,?5)",
                params![
                    request.scope,
                    command.command_id,
                    request.attempt,
                    request.digest,
                    serde_json::to_string(&result)?
                ],
            )?;
            if cancellation.is_some_and(ExecutionCancellation::is_cancelled) {
                return Err(SchedulerStoreError::Cancelled);
            }
            tx.commit()?;
        }
        Ok(result)
    }
}

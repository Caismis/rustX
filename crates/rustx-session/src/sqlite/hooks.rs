//! Fenced hook transitions use the same SQLite writer as their native owners.
//!
//! The `hook_occurrence` record holds the frozen plan and its budget clock.
//! Only rules own live work. Each rule is a `hook_run` task whose id is
//! `{occurrence}/{ordinal:020}`, so one occurrence's runs are an ordered id
//! range. A prompt submission is one `hook` submission keyed by correlation.
use super::{Session, StoreError, storage};
use crate::hooks::{
    FrozenHook, HookClaim, HookClaimResult, HookFence, HookOccurrence, HookRun, HookRunState,
    HookSubmissionReservation,
};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction};
use rustx_identity::ConversationId;
use rustx_transcript::hooks::{HookDisposition, HookOutcome, HookPhase};

mod budget;
mod journal;
use budget::Budget;
pub(super) use budget::HookClock;
pub(super) use journal::{HookJournal, before_attempt_terminal};

pub(in crate::sqlite) const OCCURRENCE_KIND: &str = "hook_occurrence";
pub(in crate::sqlite) const RUN_KIND: &str = "hook_run";
const CHANNEL: &str = "hook";
const ORDINAL_WIDTH: usize = 20;

type Error = StoreError;
#[expect(
    clippy::needless_pass_by_value,
    reason = "map_err transfers the SQLite error"
)]
fn sql(error: rusqlite::Error) -> Error {
    super::sqlite_error(&error, format!("hook store: {error}"))
}
fn encode(value: &impl serde::Serialize) -> Result<String, Error> {
    serde_json::to_string(value).map_err(|error| storage(error.to_string()))
}
fn decode<T: serde::de::DeserializeOwned>(value: &str) -> Result<T, Error> {
    serde_json::from_str(value).map_err(|error| storage(error.to_string()))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct OccurrenceRecord {
    plan: HookOccurrence,
    digest: String,
    budget: Budget,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct RunRecord {
    rule: FrozenHook,
    state: u8,
    owner: Option<String>,
    epoch: u64,
    outcome: Option<HookOutcome>,
    evidence: Option<rustx_transcript::hooks::HookEvidence>,
    disposition: Option<HookDisposition>,
}

impl RunRecord {
    fn new(rule: FrozenHook) -> Self {
        Self {
            rule,
            state: 0,
            owner: None,
            epoch: 0,
            outcome: None,
            evidence: None,
            disposition: None,
        }
    }
    fn task_status(&self) -> &'static str {
        match self.state {
            0 => crate::records::tasks::PENDING,
            1 | 2 => crate::records::tasks::RUNNING,
            _ => crate::records::tasks::TERMINAL,
        }
    }
    fn hook_state(&self) -> Result<HookRunState, Error> {
        Ok(match self.state {
            0 => HookRunState::Pending,
            1 => HookRunState::DispatchClaimed,
            2 => HookRunState::ResultRecorded,
            3 => HookRunState::Settled,
            _ => return Err(storage("invalid hook state")),
        })
    }
    fn fence(&self, key: &str, ordinal: usize) -> Option<HookFence> {
        self.owner.clone().map(|owner_id| HookFence {
            occurrence_key: key.into(),
            ordinal,
            claim_epoch: self.epoch,
            owner_id,
        })
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SubmissionRecord {
    submission: crate::hooks::HookSubmission,
    status: crate::hooks::HookSubmissionStatus,
    gates: Vec<(HookFence, HookDisposition)>,
}

fn edit_applies(
    conn: &Connection,
    expected: &crate::PendingInboundRef,
    content: &[rustx_transcript::message::types::UserContentBlock],
) -> Result<bool, Error> {
    use rustx_transcript::message::types::UserContentBlock;
    let [UserContentBlock::Text(text)] = content else {
        return Ok(false);
    };
    Ok(
        super::inbox::load_pending_exact(conn, expected.sequence)?.is_some_and(|item| {
            item.revision == expected.revision
                && item.can_edit_text(&text.text)
                && item.message.content != content
        }),
    )
}

fn submission_task_status(status: &crate::hooks::HookSubmissionStatus) -> &'static str {
    use crate::hooks::HookSubmissionStatus as Status;
    match status {
        Status::Checking | Status::Authorized => "queued",
        _ => "done",
    }
}

fn run_id(key: &str, ordinal: usize) -> String {
    format!("{key}/{ordinal:0ORDINAL_WIDTH$}")
}

fn run_range(key: &str) -> (String, String) {
    (format!("{key}/"), format!("{key}0"))
}

fn occurrence_of(conn: &Connection, key: &str) -> Result<OccurrenceRecord, Error> {
    let task =
        crate::records::tasks::read_task(conn, &store_conversation(conn)?, OCCURRENCE_KIND, key)?
            .ok_or_else(|| Error::InvalidReference("hook phase is not runnable".into()))?;
    decode(&task.record)
}

fn store_conversation(conn: &Connection) -> Result<ConversationId, Error> {
    let id: String = conn
        .query_row("SELECT rustx_conversation()", [], |row| row.get(0))
        .map_err(sql)?;
    ConversationId::parse(id).map_err(storage)
}

fn put_occurrence(tx: &Transaction<'_>, key: &str, record: &OccurrenceRecord) -> Result<(), Error> {
    let conversation = store_conversation(tx)?;
    let due_at = record.budget.started_at();
    crate::records::tasks::put_task(
        tx,
        &conversation,
        OCCURRENCE_KIND,
        key,
        crate::records::tasks::TERMINAL,
        due_at.as_deref(),
        record,
    )
}

fn charge_budget(
    tx: &Transaction<'_>,
    key: &str,
    clock: &HookClock,
    now: i64,
    monotonic: u64,
) -> Result<(u64, HookPhase), Error> {
    let mut record = occurrence_of(tx, key)?;
    let remaining = record.budget.charge(clock, now, monotonic)?;
    put_occurrence(tx, key, &record)?;
    Ok((remaining, record.plan.phase))
}

fn run_of(
    conn: &Connection,
    key: &str,
    ordinal: usize,
) -> Result<Option<(RunRecord, String)>, Error> {
    let conversation = store_conversation(conn)?;
    let task =
        crate::records::tasks::read_task(conn, &conversation, RUN_KIND, &run_id(key, ordinal))?;
    task.map(|task| {
        let record: RunRecord = decode(&task.record)?;
        Ok((record, task.id))
    })
    .transpose()
}

fn runs_of(conn: &Connection, key: &str) -> Result<Vec<(usize, RunRecord)>, Error> {
    let conversation = store_conversation(conn)?;
    let (from, before) = run_range(key);
    let tasks = crate::records::tasks::read_tasks_between(
        conn,
        &conversation,
        RUN_KIND,
        &from,
        &before,
        u32::MAX,
    )?;
    let mut runs = Vec::with_capacity(tasks.len());
    for task in tasks {
        let (_, ordinal) = run_identity(&task.id)?;
        let record: RunRecord = decode(&task.record)?;
        runs.push((ordinal, record));
    }
    Ok(runs)
}

pub(super) fn resume_observers(
    store: &Session,
    tx: &super::WriteTx<'_, '_>,
    key: &str,
) -> Result<Option<Box<HookOccurrence>>, Error> {
    let mut pending = false;
    for (ordinal, run) in runs_of(tx, key)? {
        match run.hook_state()? {
            HookRunState::Pending => pending = true,
            HookRunState::Settled => {}
            _ => store.hook_journal().retire_hook_in_tx(
                tx,
                key,
                ordinal,
                HookDisposition::Observed,
            )?,
        }
    }
    if pending {
        Ok(Some(Box::new(occurrence_of(tx, key)?.plan)))
    } else {
        Ok(None)
    }
}

fn run_identity(id: &str) -> Result<(&str, usize), Error> {
    id.rsplit_once('/')
        .and_then(|(key, ordinal)| ordinal.parse().ok().map(|index| (key, index)))
        .ok_or_else(|| storage("invalid hook run identity"))
}

fn put_run(
    tx: &Transaction<'_>,
    key: &str,
    ordinal: usize,
    record: &RunRecord,
) -> Result<(), Error> {
    let conversation = store_conversation(tx)?;
    crate::records::tasks::put_task(
        tx,
        &conversation,
        RUN_KIND,
        &run_id(key, ordinal),
        record.task_status(),
        None,
        record,
    )
}

fn update_run(
    tx: &Transaction<'_>,
    key: &str,
    ordinal: usize,
    predicate: impl FnOnce(&RunRecord) -> bool,
    change: impl FnOnce(&mut RunRecord) -> Result<(), Error>,
) -> Result<bool, Error> {
    let Some((mut record, _)) = run_of(tx, key, ordinal)? else {
        return Ok(false);
    };
    if !predicate(&record) {
        return Ok(false);
    }
    change(&mut record)?;
    put_run(tx, key, ordinal, &record)?;
    Ok(true)
}

pub(super) fn reserve(
    tx: &Transaction<'_>,
    plan: &HookOccurrence,
    runnable_at: Option<DateTime<Utc>>,
    clock: &HookClock,
) -> Result<(), Error> {
    if plan.key.is_empty()
        || plan.rules.is_empty()
        || !(1..=i64::MAX as u64).contains(&plan.phase_budget_seconds.as_millis())
    {
        return Err(Error::InvalidReference("invalid hook occurrence".into()));
    }
    let digest = blake3::hash(encode(plan)?.as_bytes()).to_hex().to_string();
    let conversation = store_conversation(tx)?;
    let existing = crate::records::tasks::read_task(tx, &conversation, OCCURRENCE_KIND, &plan.key)?;
    if let Some(existing) = existing {
        let record: OccurrenceRecord = decode(&existing.record)?;
        return if record.digest == digest {
            Ok(())
        } else {
            Err(Error::InvalidReference(
                "conflicting frozen hook plan".into(),
            ))
        };
    }
    let mut budget = Budget::new(plan.phase_budget_seconds.as_millis());
    if let Some(now) = runnable_at {
        budget.start(now.timestamp_millis(), clock);
    }
    let record = OccurrenceRecord {
        plan: plan.clone(),
        digest,
        budget,
    };
    crate::records::tasks::create_task(
        tx,
        &conversation,
        OCCURRENCE_KIND,
        &plan.key,
        crate::records::tasks::TERMINAL,
        runnable_at.map(crate::records::tasks::instant).as_deref(),
        &record,
    )?;
    for (ordinal, rule) in plan.rules.iter().enumerate() {
        if rule.scoped_rule_id.is_empty() || rule.deadline_seconds.duration().is_zero() {
            return Err(Error::InvalidReference("invalid frozen hook rule".into()));
        }
        crate::records::tasks::create_task(
            tx,
            &conversation,
            RUN_KIND,
            &run_id(&plan.key, ordinal),
            crate::records::tasks::PENDING,
            None,
            &RunRecord::new(rule.clone()),
        )?;
    }
    Ok(())
}

impl Session {
    pub(super) fn hook_journal(&self) -> HookJournal<'_> {
        HookJournal {
            guard: &self.conn,
            conversation_id: &self.conversation_id,
        }
    }

    pub(super) fn finish_submission(
        &self,
        tx: &crate::sqlite::WriteTx<'_, '_>,
        key: &str,
        expected_content: Option<&[rustx_transcript::message::types::UserContentBlock]>,
        expected_edit: Option<&crate::PendingInboundRef>,
        displacement: Option<HookDisposition>,
    ) -> Result<(), Error> {
        let Some(record) = Self::submission_by_key(tx, key)? else {
            return Ok(());
        };
        self.apply_submission(
            tx,
            key,
            record,
            expected_content,
            expected_edit,
            displacement,
        )
    }

    pub(super) fn approve_input(
        &self,
        tx: &crate::sqlite::WriteTx<'_, '_>,
        key: &str,
        record: &str,
        content: &[rustx_transcript::message::types::UserContentBlock],
    ) -> Result<(), Error> {
        self.apply_submission(tx, key, decode(record)?, Some(content), None, None)
    }

    fn apply_submission(
        &self,
        tx: &crate::sqlite::WriteTx<'_, '_>,
        key: &str,
        mut record: SubmissionRecord,
        expected_content: Option<&[rustx_transcript::message::types::UserContentBlock]>,
        expected_edit: Option<&crate::PendingInboundRef>,
        displacement: Option<HookDisposition>,
    ) -> Result<(), Error> {
        use crate::hooks::{HookInputAction, HookSubmissionStatus as Status};
        let status = record.status.clone();
        if matches!(status, Status::Accepted | Status::Unconsumed) && displacement.is_some() {
            return Ok(());
        }
        if status == Status::Checking
            && let Some(disposition) = displacement
        {
            let pending = open_runs(tx, key)?;
            for ordinal in pending {
                self.hook_journal()
                    .retire_hook_in_tx(tx, key, ordinal, disposition)?;
            }
            record.status = Status::Unconsumed;
            Self::put_submission(tx, key, &record)?;
            return Ok(());
        }
        if status != Status::Authorized {
            return Err(Error::TransactionInvalid(
                "submission has no unconsumed gate approval".into(),
            ));
        }
        if let Some(content) = expected_content {
            let edit = match &record.submission.action {
                HookInputAction::Edit { expected } => Some(expected),
                _ => None,
            };
            if record.submission.content != content || edit != expected_edit {
                return Err(Error::InvalidReference(
                    "authorized submission content or edit target changed".into(),
                ));
            }
        }
        for (fence, disposition) in &record.gates {
            self.hook_journal()
                .apply(tx, fence, displacement.unwrap_or(*disposition))?;
        }
        record.status = if displacement.is_some() {
            Status::Unconsumed
        } else {
            Status::Accepted
        };
        Self::put_submission(tx, key, &record)?;
        Ok(())
    }

    fn submission_by_key(conn: &Connection, key: &str) -> Result<Option<SubmissionRecord>, Error> {
        conn.query_row(
            "SELECT record FROM submissions WHERE conversation_id=rustx_conversation_row()
               AND channel=?1 AND correlation=?2",
            [CHANNEL, key],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(sql)?
        .map(|json| decode(&json))
        .transpose()
    }

    fn put_submission(
        tx: &Transaction<'_>,
        key: &str,
        record: &SubmissionRecord,
    ) -> Result<(), Error> {
        tx.execute(
            "INSERT INTO submissions(conversation_id,channel,correlation,status,record)
             VALUES(rustx_conversation_row(),?1,?2,?3,?4)
             ON CONFLICT(conversation_id,channel,correlation) WHERE correlation IS NOT NULL
             DO UPDATE SET status=excluded.status,record=excluded.record",
            rusqlite::params![
                CHANNEL,
                key,
                submission_task_status(&record.status),
                encode(record)?
            ],
        )
        .map_err(sql)?;
        Ok(())
    }

    fn hook_write<T: Send + 'static>(
        &self,
        write: impl FnOnce(&Self, &crate::sqlite::WriteTx<'_, '_>) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let store = self.clone();
        self.write_batch(move |tx| write(&store, tx))
    }
}

fn open_runs(conn: &Connection, key: &str) -> Result<Vec<usize>, Error> {
    Ok(runs_of(conn, key)?
        .into_iter()
        .filter_map(|(ordinal, run)| (run.state < 3).then_some(ordinal))
        .collect())
}

impl Session {
    pub fn stop_boundary(&self) -> Result<Option<rustx_transcript::hooks::StopBoundary>, Error> {
        let conn = self.lock()?;
        super::work::stop_boundary(&conn)
    }
    pub fn queue_hook_continuation(
        &self,
        boundary: &rustx_transcript::hooks::StopBoundary,
        gates: &[(HookFence, HookDisposition)],
        reason: &str,
    ) -> Result<rustx_transcript::hooks::StopBoundary, Error> {
        use rustx_transcript::hooks::HookDecision;
        use rustx_transcript::hooks::StopBoundaryState;

        crate::process_death::reach("before:hook_continuation_queued");

        let boundary = boundary.clone();
        let gates = gates.to_vec();
        let reason = reason.to_owned();
        let result = self.hook_write(move |store, tx| {
            let boundary = &boundary;
            let gates = &gates;
            let reason = reason.as_str();
            if super::work::stop_boundary(tx)?.as_ref() != Some(boundary)
                || boundary.state != StopBoundaryState::PendingHooks
            {
                return Err(Error::InvalidReference(
                    "Stop boundary lost its owner".into(),
                ));
            }
            let mut found = false;
            for (fence, disposition) in gates {
                if fence.occurrence_key != boundary.key {
                    return Err(Error::InvalidReference(
                        "Stop receipt belongs to another boundary".into(),
                    ));
                }
                let Some((run, _)) = run_of(tx, &boundary.key, fence.ordinal)? else {
                    return Err(Error::InvalidReference(
                        "missing recorded continuation".into(),
                    ));
                };
                let owned = run.state == 2
                    && run.owner.as_deref() == Some(fence.owner_id.as_str())
                    && run.epoch == fence.claim_epoch;
                if !owned {
                    return Err(Error::InvalidReference("stale hook claim".into()));
                }
                let saved: HookOutcome = run
                    .outcome
                    .clone()
                    .ok_or_else(|| storage("missing recorded continuation"))?;
                match saved {
                    HookOutcome::Returned {
                        reply: HookDecision::ContinueOnce { reason: proposed },
                    } => {
                        if found || proposed != reason {
                            return Err(Error::InvalidReference(
                                "conflicting Stop continuation".into(),
                            ));
                        }
                        found = true;
                    }
                    _ => store.hook_journal().apply(tx, fence, *disposition)?,
                }
            }
            if !found {
                return Err(storage("missing recorded continuation"));
            }
            let mut next = boundary.clone();
            next.state = StopBoundaryState::ContinuationQueued {
                reason: reason.into(),
            };
            store
                .hook_journal()
                .stop_transition(tx, &boundary.attempt_id, Some(next.clone()))?;
            Ok(next)
        })?;
        crate::process_death::reach("after:hook_continuation_queued");
        Ok(result)
    }
    /// Check the address before resolving a command on the Client. Edit
    /// reservation checks the revision again after that asynchronous work.
    pub fn prompt_applies(
        &self,
        action: &crate::hooks::HookInputAction,
        content: &[rustx_transcript::message::types::UserContentBlock],
    ) -> Result<bool, Error> {
        use crate::hooks::HookInputAction;
        match action{
            HookInputAction::StartOrSteer{target}=>self.lock()?.query_row(
                "SELECT active_attempt IS ?1 AND (record->>'$.aborted_attempt'=active_attempt) IS NOT 1
                 FROM conversations WHERE id=rustx_conversation_row()",
                [target.as_ref().map(rustx_identity::AttemptId::as_str)],|row|row.get(0),
            ).map_err(sql),
            HookInputAction::Edit{expected}=>edit_applies(&*self.lock()?,expected,content),
            HookInputAction::Submit|HookInputAction::Queue=>Ok(true),
        }
    }

    pub fn reserve_hook_submission(
        &self,
        plan: &HookOccurrence,
        submission: &crate::hooks::HookSubmission,
        now: DateTime<Utc>,
    ) -> Result<HookSubmissionReservation, Error> {
        use crate::hooks::{HookInputAction, HookSubmissionStatus};
        if plan.phase != HookPhase::UserPromptSubmit
            || plan.key != submission.correlation
            || submission.correlation.is_empty()
        {
            return Err(Error::InvalidReference("invalid hook submission".into()));
        }
        let plan = plan.clone();
        let submission = submission.clone();
        self.hook_write(move |store, tx| {
            let plan = &plan;
            let submission = &submission;
            if let Some(existing) = Self::submission_by_key(tx, &submission.correlation)? {
                if existing.submission != *submission {
                    return Err(Error::CorrelationConflict {
                        correlation: submission.correlation.clone(),
                    });
                }
                return Ok(HookSubmissionReservation::AlreadyRecorded);
            }
            if let HookInputAction::Edit { expected } = &submission.action
                && !edit_applies(tx, expected, &submission.content)?
            {
                return Ok(HookSubmissionReservation::IneligibleEdit);
            }
            reserve(tx, plan, Some(now), &store.conn.hook_clock)?;
            let record = SubmissionRecord {
                submission: submission.clone(),
                status: HookSubmissionStatus::Checking,
                gates: vec![],
            };
            Self::put_submission(tx, &submission.correlation, &record)?;
            Ok(HookSubmissionReservation::Reserved)
        })
    }

    pub fn record_submission_decision(
        &self,
        key: &str,
        reason: Option<&str>,
        gates: &[(HookFence, HookDisposition)],
    ) -> Result<(), Error> {
        use crate::hooks::HookSubmissionStatus as Status;
        let key = key.to_owned();
        let reason = reason.map(str::to_owned);
        let gates = gates.to_vec();
        self.hook_write(move |store, tx| {
            let key = key.as_str();
            let reason = reason.as_deref();
            let gates = &gates;
            let status = reason.map_or(Status::Authorized, |reason| Status::Rejected {
                reason: reason.into(),
            });
            let Some(mut record) = Self::submission_by_key(tx, key)? else {
                return Err(Error::TransactionInvalid(
                    "submission decision already settled".into(),
                ));
            };
            if record.status != Status::Checking {
                return Err(Error::TransactionInvalid(
                    "submission decision already settled".into(),
                ));
            }
            record.gates.clone_from(gates);
            record.status = status;
            Self::put_submission(tx, key, &record)?;
            if reason.is_some() {
                for (fence, receipt) in gates {
                    store.hook_journal().apply(tx, fence, *receipt)?;
                }
            }
            Ok(())
        })?;
        crate::process_death::reach("after:hook_submission_decision");
        Ok(())
    }

    pub fn displace_submission(
        &self,
        key: &str,
        disposition: HookDisposition,
    ) -> Result<(), Error> {
        let key = key.to_owned();
        self.hook_write(move |store, tx| {
            let key = key.as_str();
            store.finish_submission(tx, key, None, None, Some(disposition))
        })
    }

    pub fn hook_submission_status(
        &self,
        correlation: &str,
    ) -> Result<Option<crate::hooks::HookSubmissionStatus>, Error> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT record->'$.status' FROM submissions WHERE conversation_id=rustx_conversation_row()
               AND channel=?1 AND correlation=?2",
            [CHANNEL,correlation],|row|row.get::<_,String>(0),
        ).optional().map_err(sql)?.map(|json|decode(&json)).transpose()
    }

    /// Select only the first outstanding prompt in reservation order. Updating
    /// its decision preserves the row ID until acceptance retires the row.
    pub fn next_hook_submission(
        &self,
    ) -> Result<
        Option<(
            crate::hooks::HookSubmission,
            crate::hooks::HookSubmissionStatus,
        )>,
        Error,
    > {
        let conn = self.lock()?;
        let mut statement = conn
            .prepare_cached(
                "SELECT record FROM submissions WHERE conversation_id=rustx_conversation_row()
             AND channel='hook' AND status='queued' ORDER BY id LIMIT 1",
            )
            .map_err(sql)?;
        let row = statement
            .query_row([], |row| row.get::<_, String>(0))
            .optional()
            .map_err(sql)?;
        row.map(|json| {
            let record: SubmissionRecord = decode(&json)?;
            Ok((record.submission, record.status))
        })
        .transpose()
    }

    pub fn reserve_hook_occurrence(
        &self,
        plan: &HookOccurrence,
        now: Option<DateTime<Utc>>,
    ) -> Result<(), Error> {
        let plan = plan.clone();
        self.hook_write(move |store, tx| {
            let plan = &plan;
            reserve(tx, plan, now, &store.conn.hook_clock)
        })
    }

    pub fn start_hook_budget(&self, key: &str, now: DateTime<Utc>) -> Result<(), Error> {
        let key = key.to_owned();
        self.hook_write(move |store, tx| {
            let key = key.as_str();
            let mut record = occurrence_of(tx, key)?;
            if record.budget.started.is_none() {
                record
                    .budget
                    .start(now.timestamp_millis(), &store.conn.hook_clock);
                put_occurrence(tx, key, &record)?;
            }
            Ok(())
        })
    }

    pub fn claim_hook_run(
        &self,
        key: &str,
        ordinal: usize,
        owner: &str,
        now: DateTime<Utc>,
        monotonic_elapsed_ms: u64,
    ) -> Result<HookClaimResult, Error> {
        if owner.is_empty() {
            return Err(Error::InvalidReference("empty hook owner".into()));
        }
        crate::process_death::reach("before:hook_dispatch_claim");
        let key = key.to_owned();
        let owner = owner.to_owned();
        let result = self.hook_write(move |store, tx| {
            let key = key.as_str();
            let owner = owner.as_str();
            let Some((mut run, _)) = run_of(tx, key, ordinal)? else {
                return Err(Error::InvalidReference("hook phase is not runnable".into()));
            };
            if run.state != 0 {
                return Ok(HookClaimResult::AlreadyClaimed);
            }
            let (remaining, phase) = charge_budget(
                tx,
                key,
                &store.conn.hook_clock,
                now.timestamp_millis(),
                monotonic_elapsed_ms,
            )?;
            if remaining == 0 {
                let stop = phase == HookPhase::Stop;
                let runs = runs_of(tx, key)?;
                for (item, run) in runs {
                    if run.state != 0 {
                        continue;
                    }
                    let skipped = stop && item > ordinal;
                    let disposition = if skipped {
                        HookDisposition::SkippedAfterPriorFailure
                    } else {
                        HookDisposition::PhaseBudgetExhausted
                    };
                    let mut run = run;
                    run.state = 3;
                    run.outcome = (!skipped).then_some(HookOutcome::PhaseBudgetExhausted);
                    run.disposition = Some(disposition);
                    put_run(tx, key, item, &run)?;
                    store
                        .hook_journal()
                        .append_hook_fact(tx, key, item, Some(disposition))?;
                }
                return Ok(HookClaimResult::BudgetExhausted);
            }
            let deadline_seconds = rustx_execution_protocol::Seconds::from_millis(
                remaining.min(run.rule.deadline_seconds.as_millis()),
            );
            run.state = 1;
            run.owner = Some(owner.into());
            run.epoch = run.epoch.saturating_add(1);
            let epoch = run.epoch;
            put_run(tx, key, ordinal, &run)?;
            store
                .hook_journal()
                .append_hook_fact(tx, key, ordinal, None)?;
            Ok(HookClaimResult::Claimed(HookClaim {
                deadline_seconds,
                fence: HookFence {
                    occurrence_key: key.into(),
                    ordinal,
                    owner_id: owner.into(),
                    claim_epoch: epoch,
                },
            }))
        })?;
        crate::process_death::reach("after:hook_dispatch_claim");
        Ok(result)
    }

    pub fn record_hook_evidence(
        &self,
        fence: &HookFence,
        outcome: &HookOutcome,
        evidence: Option<&rustx_transcript::hooks::HookEvidence>,
        elapsed_ms: u64,
    ) -> Result<(), Error> {
        crate::process_death::reach("before:hook_result_recorded");
        let fence = fence.clone();
        let outcome = outcome.clone();
        let evidence = evidence.cloned();
        self.hook_write(move |store, tx| {
            let fence = &fence;
            let outcome = &outcome;
            let evidence = evidence.as_ref();
            let changed = update_run(
                tx,
                &fence.occurrence_key,
                fence.ordinal,
                |run| {
                    run.state == 1
                        && run.owner.as_deref() == Some(fence.owner_id.as_str())
                        && run.epoch == fence.claim_epoch
                },
                |run| {
                    run.state = 2;
                    run.outcome = Some(outcome.clone());
                    run.evidence = evidence.cloned();
                    Ok(())
                },
            )?;
            if !changed {
                return Err(Error::InvalidReference("stale hook claim".into()));
            }
            charge_budget(
                tx,
                &fence.occurrence_key,
                &store.conn.hook_clock,
                Utc::now().timestamp_millis(),
                elapsed_ms,
            )?;
            Ok(())
        })?;
        crate::process_death::reach("after:hook_result_recorded");
        Ok(())
    }

    pub fn settle_hook_run(
        &self,
        fence: &HookFence,
        disposition: HookDisposition,
    ) -> Result<(), Error> {
        let fence = fence.clone();
        self.hook_write(move |store, tx| {
            let fence = &fence;
            store.hook_journal().apply(tx, fence, disposition)
        })
    }

    /// Native retirement is serialized with a competing claim or result write.
    /// Pending work is never launched and confirmed evidence survives retirement.
    pub fn retire_hook_run(
        &self,
        key: &str,
        ordinal: usize,
        disposition: HookDisposition,
    ) -> Result<(), Error> {
        let key = key.to_owned();
        self.hook_write(move |store, tx| {
            let key = key.as_str();
            store
                .hook_journal()
                .retire_hook_in_tx(tx, key, ordinal, disposition)
        })
    }

    /// Called under exclusive recovery ownership before resuming a surviving decision boundary.
    pub fn recover_hook_owner(&self, key: &str, owner: &str) -> Result<(), Error> {
        let key = key.to_owned();
        let owner = owner.to_owned();
        self.hook_write(move |_, tx| {
            let key = key.as_str();
            let owner = owner.as_str();
            let phase = occurrence_of(tx, key)?.plan.phase;
            if matches!(phase, HookPhase::PreToolUse | HookPhase::PostToolUse) || owner.is_empty() {
                return Err(Error::InvalidReference(
                    "recovery cannot take a tool hook dispatch claim".into(),
                ));
            }
            for (ordinal, mut run) in runs_of(tx, key)? {
                if run.state == 1 || run.state == 2 {
                    if run.state == 1 {
                        run.outcome = Some(HookOutcome::OutcomeUnknown);
                    }
                    run.state = 2;
                    run.epoch = run.epoch.saturating_add(1);
                    run.owner = Some(owner.into());
                    put_run(tx, key, ordinal, &run)?;
                }
            }
            Ok(())
        })
    }

    /// Checkpoint recovered elapsed time and anchor subsequent waits to this
    /// writer's monotonic clock before returning the remaining phase budget.
    pub fn checkpoint_hook_budget(&self, key: &str, now: DateTime<Utc>) -> Result<u64, Error> {
        let key = key.to_owned();
        self.hook_write(move |store, tx| {
            let key = key.as_str();
            charge_budget(tx, key, &store.conn.hook_clock, now.timestamp_millis(), 0)
                .map(|(remaining, _)| remaining)
        })
    }

    pub fn read_hook_occurrence(&self, key: &str) -> Result<Option<HookOccurrence>, Error> {
        let conn = self.lock()?;
        let conversation = store_conversation(&conn)?;
        let task = crate::records::tasks::read_task(&conn, &conversation, OCCURRENCE_KIND, key)?;
        let Some(task) = task else {
            return Ok(None);
        };
        let record: OccurrenceRecord = decode(&task.record)?;
        Ok(Some(record.plan))
    }

    pub fn read_hook_runs(&self, key: &str) -> Result<Vec<HookRun>, Error> {
        let conn = self.lock()?;
        runs_of(&conn, key)?
            .into_iter()
            .map(|(ordinal, run)| {
                Ok(HookRun {
                    fence: run.fence(key, ordinal),
                    state: run.hook_state()?,
                    rule: run.rule,
                    outcome: run.outcome,
                    disposition: run.disposition,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;

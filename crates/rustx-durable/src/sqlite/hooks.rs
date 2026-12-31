//! Fenced hook transitions use the same SQLite writer as their native owners.
//!
//! An occurrence is one `hook_occurrence` task whose record holds the frozen
//! plan and its budget clock; each rule is one `hook_run` task whose id is
//! `{occurrence}/{ordinal:020}`, so one occurrence's runs are an ordered id
//! range. A prompt submission is one `hook` submission keyed by correlation.
use super::{ConversationStoreError, SqliteConversationStore, storage};
use crate::hooks::{
    FrozenHook, HookClaim, HookClaimResult, HookFence, HookOccurrence, HookRun, HookRunState,
    HookStore, HookSubmissionReservation,
};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, Transaction};
use rustx_types::events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_types::hooks::{HookDisposition, HookOutcome, HookPhase};
use rustx_types::message::types::UserMessageBlock;
use rustx_types::runtime::identity::{AttemptId, ConversationId, TurnId};

mod budget;
mod journal;
use budget::Budget;
pub(super) use budget::HookClock;
pub(super) use journal::{HookJournal, before_attempt_terminal, validate_request_hook_retry};

pub(in crate::sqlite) const OCCURRENCE_KIND: &str = "hook_occurrence";
pub(in crate::sqlite) const RUN_KIND: &str = "hook_run";
const CHANNEL: &str = "hook";
const ORDINAL_WIDTH: usize = 20;

type Error = ConversationStoreError;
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
    evidence: Option<rustx_types::hooks::HookEvidence>,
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
    key: String,
    status: crate::hooks::HookSubmissionStatus,
    gates: Vec<(HookFence, HookDisposition)>,
}

fn submission_task_status(status: &crate::hooks::HookSubmissionStatus) -> &'static str {
    use crate::hooks::HookSubmissionStatus as Status;
    match status {
        Status::Checking | Status::Authorized => crate::records::submissions::QUEUED,
        _ => crate::records::submissions::DONE,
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

fn budget_of(conn: &Connection, key: &str) -> Result<Budget, Error> {
    Ok(occurrence_of(conn, key)?.budget)
}

fn put_occurrence(tx: &Transaction<'_>, key: &str, record: &OccurrenceRecord) -> Result<(), Error> {
    let conversation = store_conversation(tx)?;
    let status = if record.budget.started.is_some() {
        crate::records::tasks::RUNNING
    } else {
        crate::records::tasks::PENDING
    };
    let due_at = record.budget.started_at();
    crate::records::tasks::put_task(
        tx,
        &conversation,
        OCCURRENCE_KIND,
        key,
        status,
        due_at.as_deref(),
        record,
    )
}

fn put_budget(tx: &Transaction<'_>, key: &str, budget: &Budget) -> Result<(), Error> {
    let mut record = occurrence_of(tx, key)?;
    record.budget = budget.clone();
    put_occurrence(tx, key, &record)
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
        let ordinal = ordinal_of_run(&task.id)?;
        let record: RunRecord = decode(&task.record)?;
        runs.push((ordinal, record));
    }
    Ok(runs)
}

fn ordinal_of_run(id: &str) -> Result<usize, Error> {
    id.rsplit_once('/')
        .map(|(_, ordinal)| ordinal)
        .and_then(|ordinal| ordinal.parse().ok())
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
        if runnable_at.is_some() {
            crate::records::tasks::RUNNING
        } else {
            crate::records::tasks::PENDING
        },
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

impl SqliteConversationStore {
    pub(super) fn reserve_after_run(
        &self,
        tx: &Transaction<'_>,
        plan: &HookOccurrence,
        attempt: &AttemptId,
        turn: &TurnId,
    ) -> Result<(), Error> {
        if plan.phase != HookPhase::AfterRun
            || plan.attempt_id.as_ref() != Some(attempt)
            || plan.turn_id.as_ref() != Some(turn)
        {
            return Err(Error::InvalidReference(
                "AfterRun plan belongs to a different completed turn".into(),
            ));
        }
        reserve(tx, plan, Some(Utc::now()), &self.conn.hook_clock)
    }

    pub(super) fn hook_journal(&self) -> HookJournal<'_> {
        HookJournal {
            guard: &self.conn.event_guard,
            conversation_id: &self.conversation_id,
        }
    }

    pub(super) fn finish_submission(
        &self,
        tx: &Transaction<'_>,
        key: &str,
        expected_content: Option<&[rustx_types::message::types::UserContentBlock]>,
        expected_edit: Option<&crate::PendingInboundRef>,
        displacement: Option<HookDisposition>,
    ) -> Result<(), Error> {
        use crate::hooks::{HookInputAction, HookSubmissionStatus as Status};
        let Some(mut record) = self.submission_by_key(tx, key)? else {
            return Ok(());
        };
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
            self.put_submission(tx, key, &record)?;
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
        self.put_submission(tx, key, &record)?;
        Ok(())
    }

    fn submission_by_key(
        &self,
        conn: &Connection,
        key: &str,
    ) -> Result<Option<SubmissionRecord>, Error> {
        crate::records::submissions::read_by_correlation(conn, &self.conversation_id, CHANNEL, key)?
            .map(|submission| decode(&submission.record))
            .transpose()
    }

    fn put_submission(
        &self,
        tx: &Transaction<'_>,
        key: &str,
        record: &SubmissionRecord,
    ) -> Result<(), Error> {
        let existing = crate::records::submissions::read_by_correlation(
            tx,
            &self.conversation_id,
            CHANNEL,
            key,
        )?;
        if let Some(existing) = existing {
            crate::records::submissions::update_submission(
                tx,
                &self.conversation_id,
                CHANNEL,
                existing.id,
                submission_task_status(&record.status),
                record,
            )?;
            return Ok(());
        }
        crate::records::submissions::put_submission(
            tx,
            &self.conversation_id,
            CHANNEL,
            Some(key),
            submission_task_status(&record.status),
            record,
        )?;
        Ok(())
    }

    fn hook_write<T: Send + 'static>(
        &self,
        write: impl FnOnce(&Self, &Transaction<'_>) -> Result<T, Error> + Send + 'static,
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

fn open_plans(conn: &Connection) -> Result<Vec<HookOccurrence>, Error> {
    let mut statement = conn
        .prepare_cached(
            "SELECT task_key FROM tasks INDEXED BY tasks_open
         WHERE conversation_id=rustx_conversation_row() AND kind=?1 AND status<>'terminal'",
        )
        .map_err(sql)?;
    let mut keys = std::collections::BTreeSet::new();
    for row in statement
        .query_map([RUN_KIND], |row| row.get::<_, String>(0))
        .map_err(sql)?
    {
        let mut id = row.map_err(sql)?;
        let separator = id
            .rfind('/')
            .ok_or_else(|| storage("invalid hook run identity"))?;
        id.truncate(separator);
        keys.insert(id);
    }
    keys.into_iter()
        .map(|key| Ok(occurrence_of(conn, &key)?.plan))
        .collect()
}

impl HookStore for SqliteConversationStore {
    fn latest_attempt_human(&self, attempt: &AttemptId) -> Result<Option<UserMessageBlock>, Error> {
        let conn = self.lock()?;
        let Some(id) = super::reading::latest_attempt_human_id(&conn, attempt)? else {
            return Ok(None);
        };
        match super::canonical::ledger::load_message(&conn, &id)? {
            super::MessageBlock::User(message) => Ok(Some(message)),
            _ => Err(storage("Human adoption has no User message")),
        }
    }

    fn unfinished_request_hook(&self) -> Result<Option<HookOccurrence>, Error> {
        let conn = self.lock()?;
        Ok(open_plans(&conn)?
            .into_iter()
            .find(|plan| plan.phase == HookPhase::BeforeModelRequest))
    }

    fn unfinished_after_run(&self) -> Result<Option<HookOccurrence>, Error> {
        let conn = self.lock()?;
        Ok(open_plans(&conn)?
            .into_iter()
            .find(|plan| plan.phase == HookPhase::AfterRun))
    }

    fn complete_after_stop(
        &self,
        event: RuntimeEventEnvelope,
        plan: Option<&HookOccurrence>,
    ) -> Result<RuntimeEventEnvelope, Error> {
        if !matches!(event.event, RuntimeEvent::AttemptCompleted { .. }) {
            return Err(Error::InvalidReference(
                "Stop must commit AttemptCompleted".into(),
            ));
        }
        self.append_event_internal(event, super::journal::AppendOrigin::Stop(plan.cloned()))
    }

    fn stop_boundary(&self) -> Result<Option<crate::hooks::StopBoundary>, Error> {
        let conn = self.lock()?;
        Ok(super::recovery_frontier::read(&conn)?.stop_boundary)
    }
    fn queue_hook_continuation(
        &self,
        boundary: &crate::hooks::StopBoundary,
        gates: &[(HookFence, HookDisposition)],
        reason: &str,
    ) -> Result<crate::hooks::StopBoundary, Error> {
        use crate::hooks::StopBoundaryState;
        use rustx_types::hooks::HookDecision;

        crate::process_death::reach("before:hook_continuation_queued");

        let boundary = boundary.clone();
        let gates = gates.to_vec();
        let reason = reason.to_owned();
        let result = self.hook_write(move |store, tx| {
            let boundary = &boundary;
            let gates = &gates;
            let reason = reason.as_str();
            let frontier = super::recovery_frontier::read(tx)?;
            if frontier.stop_boundary.as_ref() != Some(boundary)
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
    fn reserve_hook_submission(
        &self,
        plan: &HookOccurrence,
        submission: &crate::hooks::HookSubmission,
        now: DateTime<Utc>,
    ) -> Result<HookSubmissionReservation, Error> {
        use crate::hooks::{HookInputAction, HookSubmissionStatus};
        if plan.phase != HookPhase::UserPromptSubmit || submission.correlation.is_empty() {
            return Err(Error::InvalidReference("invalid hook submission".into()));
        }
        let plan = plan.clone();
        let submission = submission.clone();
        self.hook_write(move |store, tx| {
            let plan = &plan;
            let submission = &submission;
            if let Some(existing) = store.submission_by_key(tx, &submission.correlation)? {
                if existing.submission != *submission {
                    return Err(Error::CorrelationConflict {
                        correlation: submission.correlation.clone(),
                    });
                }
                return Ok(HookSubmissionReservation::AlreadyRecorded);
            }
            if let HookInputAction::Edit { expected } = &submission.action {
                use rustx_types::message::types::UserContentBlock;
                let [UserContentBlock::Text(text)] = submission.content.as_slice() else {
                    return Ok(HookSubmissionReservation::IneligibleEdit);
                };
                let pending = super::inbox::load_pending_exact(tx, expected.sequence)?;
                if !pending.is_some_and(|item| {
                    item.revision == expected.revision
                        && item.can_edit_text(&text.text)
                        && item.message.content != submission.content
                }) {
                    return Ok(HookSubmissionReservation::IneligibleEdit);
                }
            }
            reserve(tx, plan, Some(now), &store.conn.hook_clock)?;
            let record = SubmissionRecord {
                submission: submission.clone(),
                key: plan.key.clone(),
                status: HookSubmissionStatus::Checking,
                gates: vec![],
            };
            store.put_submission(tx, &submission.correlation, &record)?;
            Ok(HookSubmissionReservation::Reserved)
        })
    }

    fn record_submission_decision(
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
            let Some(mut record) = store.submission_by_key(tx, key)? else {
                return Err(Error::TransactionInvalid(
                    "submission decision already settled".into(),
                ));
            };
            if record.key != key || record.status != Status::Checking {
                return Err(Error::TransactionInvalid(
                    "submission decision already settled".into(),
                ));
            }
            record.gates.clone_from(gates);
            record.status = status;
            store.put_submission(tx, key, &record)?;
            if reason.is_some() {
                for (fence, receipt) in gates {
                    store.hook_journal().apply(tx, fence, *receipt)?;
                }
            }
            Ok(())
        })
    }

    fn displace_submission(&self, key: &str, disposition: HookDisposition) -> Result<(), Error> {
        let key = key.to_owned();
        self.hook_write(move |store, tx| {
            let key = key.as_str();
            store.finish_submission(tx, key, None, None, Some(disposition))
        })
    }

    fn hook_submission_status(
        &self,
        correlation: &str,
    ) -> Result<Option<crate::hooks::HookSubmissionStatus>, Error> {
        let conn = self.lock()?;
        self.submission_by_key(&conn, correlation)
            .map(|record| record.map(|record| record.status))
    }
    fn unfinished_submissions(&self) -> Result<Vec<(String, crate::hooks::HookSubmission)>, Error> {
        use crate::hooks::HookSubmissionStatus as Status;
        let conn = self.lock()?;
        let submissions = crate::records::submissions::read_submissions(
            &conn,
            &self.conversation_id,
            CHANNEL,
            Some(crate::records::submissions::QUEUED),
            u32::MAX,
        )?;
        let mut unfinished = Vec::new();
        for submission in submissions {
            let record: SubmissionRecord = decode(&submission.record)?;
            if matches!(record.status, Status::Checking | Status::Authorized) {
                unfinished.push((record.key, record.submission));
            }
        }
        unfinished.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(unfinished)
    }

    fn reserve_hook_occurrence(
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

    fn start_hook_budget(&self, key: &str, now: DateTime<Utc>) -> Result<(), Error> {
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
            Budget::read(tx, key)?;
            Ok(())
        })
    }

    fn claim_hook_run(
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
            let budget = Budget::read(tx, key)?;
            let remaining = budget.charge(
                tx,
                key,
                &store.conn.hook_clock,
                now.timestamp_millis(),
                monotonic_elapsed_ms,
            )?;
            if remaining == 0 {
                let phase = occurrence_of(tx, key)?.plan.phase;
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
                    run.outcome = (!skipped).then_some(HookOutcome::PhaseBudgetExhausted);
                    if phase == HookPhase::BeforeModelRequest {
                        run.state = 2;
                        run.owner = Some(owner.into());
                    } else {
                        run.state = 3;
                        run.disposition = Some(disposition);
                    }
                    put_run(tx, key, item, &run)?;
                    store
                        .hook_journal()
                        .append_hook_fact(tx, key, item, run.disposition)?;
                }
                return Ok(HookClaimResult::BudgetExhausted);
            }
            let deadline_seconds = rustx_types::Seconds::from_millis(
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

    fn record_hook_evidence(
        &self,
        fence: &HookFence,
        outcome: &HookOutcome,
        evidence: Option<&rustx_types::hooks::HookEvidence>,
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
            Budget::read(tx, &fence.occurrence_key)?.charge(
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

    fn settle_hook_run(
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

    fn retire_hook_run(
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

    fn recover_hook_owner(&self, key: &str, owner: &str) -> Result<(), Error> {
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

    fn checkpoint_hook_budget(&self, key: &str, now: DateTime<Utc>) -> Result<u64, Error> {
        let key = key.to_owned();
        self.hook_write(move |store, tx| {
            let key = key.as_str();
            Budget::read(tx, key)?.charge(
                tx,
                key,
                &store.conn.hook_clock,
                now.timestamp_millis(),
                0,
            )
        })
    }

    fn read_hook_occurrence(&self, key: &str) -> Result<Option<HookOccurrence>, Error> {
        let conn = self.lock()?;
        let conversation = store_conversation(&conn)?;
        let task = crate::records::tasks::read_task(&conn, &conversation, OCCURRENCE_KIND, key)?;
        let Some(task) = task else {
            return Ok(None);
        };
        let record: OccurrenceRecord = decode(&task.record)?;
        Ok(Some(record.plan))
    }

    fn read_hook_runs(&self, key: &str) -> Result<Vec<HookRun>, Error> {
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
pub(super) mod tests;

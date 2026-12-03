//! Fenced hook transitions use the same SQLite writer as their native owners.
use super::{ConversationStoreError, SqliteConversationStore, storage};
use crate::hooks::{
    FrozenHook, HookClaim, HookClaimResult, HookFence, HookOccurrence, HookRun, HookRunState,
    HookStore, HookSubmissionReservation,
};
use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use rustx_types::hooks::{HookDisposition, HookOutcome, HookPhase};
use rustx_types::runtime::identity::AttemptId;

mod budget;
mod journal;
mod schema;
use budget::Budget;
pub(super) use budget::HookClock;
pub(super) use journal::{HookJournal, before_attempt_terminal};
pub(super) use schema::{create_schema, verify_schema};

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
pub(super) fn reserve(
    tx: &Transaction<'_>,
    plan: &HookOccurrence,
    runnable_at: Option<DateTime<Utc>>,
    clock: &HookClock,
) -> Result<(), Error> {
    if plan.key.is_empty()
        || plan.rules.is_empty()
        || !(1..=i64::MAX as u64).contains(&plan.phase_budget_ms)
    {
        return Err(Error::InvalidReference("invalid hook occurrence".into()));
    }
    let digest = blake3::hash(encode(plan)?.as_bytes()).to_hex().to_string();
    let inserted = tx
        .execute(
            "INSERT INTO hook_occurrences(occurrence_key, attempt_id, phase, phase_budget_ms,
                 budget_started_at_utc, plan_digest, turn_id, budget_clock_owner,
                 budget_clock_tick, last_wall_utc)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?5)
                 ON CONFLICT(occurrence_key) DO NOTHING",
            params![
                plan.key,
                plan.attempt_id.as_ref().map(AttemptId::as_str),
                encode(&plan.phase)?,
                plan.phase_budget_ms,
                runnable_at.map(|t| t.timestamp_millis()),
                digest,
                plan.turn_id
                    .as_ref()
                    .map(rustx_types::runtime::identity::TurnId::as_str),
                clock.owner,
                clock.tick()
            ],
        )
        .map_err(sql)?;
    if inserted == 0 {
        let identical: bool = tx
            .query_row(
                "SELECT plan_digest=?2 FROM hook_occurrences WHERE occurrence_key=?1",
                params![plan.key, digest],
                |r| r.get(0),
            )
            .map_err(sql)?;
        return if identical {
            Ok(())
        } else {
            Err(Error::InvalidReference(
                "conflicting frozen hook plan".into(),
            ))
        };
    }
    for (ordinal, rule) in plan.rules.iter().enumerate() {
        if rule.scoped_rule_id.is_empty() || rule.deadline_ms == 0 {
            return Err(Error::InvalidReference("invalid frozen hook rule".into()));
        }
        tx.execute(
            "INSERT INTO hook_runs(occurrence_key, ordinal, scoped_rule_id, tool_call_id,
                 frozen)
                 VALUES(?1, ?2, ?3, ?4, ?5)",
            params![
                plan.key,
                ordinal,
                rule.scoped_rule_id,
                rule.tool_call_id.as_ref().map_or("", |id| id.as_str()),
                encode(rule)?
            ],
        )
        .map_err(sql)?;
    }
    Ok(())
}

impl SqliteConversationStore {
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
        displaced: bool,
    ) -> Result<(), Error> {
        use crate::hooks::{HookInputAction, HookSubmission, HookSubmissionStatus as Status};
        let row: Option<(String, String, String)> = tx
            .query_row(
                "SELECT submission,status,gates FROM hook_submissions WHERE correlation=?1",
                [key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(sql)?;
        let Some((request, status, gates)) = row else {
            return Ok(());
        };
        let status: Status = decode(&status)?;
        if matches!(status, Status::Accepted | Status::Unconsumed) && displaced {
            return Ok(());
        }
        if status == Status::Checking && displaced {
            let mut statement = tx
                .prepare_cached(
                    "SELECT ordinal
                 FROM hook_runs
                 WHERE occurrence_key=?1 AND state<3
                 ORDER BY ordinal",
                )
                .map_err(sql)?;
            let pending = statement
                .query_map([key], |row| row.get::<_, usize>(0))
                .map_err(sql)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(sql)?;
            drop(statement);
            for ordinal in pending {
                self.hook_journal().retire_hook_in_tx(
                    tx,
                    key,
                    ordinal,
                    HookDisposition::DisplacedByRevision,
                )?;
            }
            tx.execute(
                "UPDATE hook_submissions SET status=?2 WHERE correlation=?1",
                params![key, encode(&Status::Unconsumed)?],
            )
            .map_err(sql)?;
            return Ok(());
        }
        if status != Status::Authorized {
            return Err(Error::TransactionInvalid(
                "submission has no unconsumed gate approval".into(),
            ));
        }
        if let Some(content) = expected_content {
            let request: HookSubmission = decode(&request)?;
            let edit = match &request.action {
                HookInputAction::Edit { expected } => Some(expected),
                _ => None,
            };
            if request.content != content || edit != expected_edit {
                return Err(Error::InvalidReference(
                    "authorized submission content or edit target changed".into(),
                ));
            }
        }
        for (fence, disposition) in decode::<Vec<(HookFence, HookDisposition)>>(&gates)? {
            self.hook_journal().apply(
                tx,
                &fence,
                if displaced {
                    HookDisposition::DisplacedByRevision
                } else {
                    disposition
                },
            )?;
        }
        tx.execute(
            "UPDATE hook_submissions SET status=?2 WHERE correlation=?1",
            params![
                key,
                encode(&if displaced {
                    Status::Unconsumed
                } else {
                    Status::Accepted
                })?
            ],
        )
        .map_err(sql)?;
        Ok(())
    }

    fn hook_write<T>(
        &self,
        write: impl FnOnce(&Transaction<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut connection = self.lock()?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let receipt = write(&tx)?;
        tx.commit().map_err(sql)?;
        Ok(receipt)
    }
}

impl HookStore for SqliteConversationStore {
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

        let result = self.hook_write(|tx| {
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
                let saved: String = tx
                    .query_row(
                        "SELECT outcome FROM hook_runs WHERE occurrence_key=?1 AND ordinal=?2
                     AND state=2 AND owner_id=?3 AND claim_epoch=?4",
                        params![
                            boundary.key,
                            fence.ordinal,
                            fence.owner_id,
                            fence.claim_epoch
                        ],
                        |row| row.get(0),
                    )
                    .map_err(sql)?;
                match decode(&saved)? {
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
                    _ => self.hook_journal().apply(tx, fence, *disposition)?,
                }
            }
            if !found {
                return Err(storage("missing recorded continuation"));
            }
            let mut next = boundary.clone();
            next.state = StopBoundaryState::ContinuationQueued {
                reason: reason.into(),
            };
            self.hook_journal()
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
        self.hook_write(|tx| {
            let existing: Option<String> = tx
                .query_row(
                    "SELECT submission FROM hook_submissions WHERE correlation=?1",
                    [&submission.correlation],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql)?;
            if let Some(existing) = existing {
                if existing != encode(submission)? {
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
            reserve(tx, plan, Some(now), &self.conn.hook_clock)?;
            tx.execute(
                "INSERT INTO hook_submissions(correlation, occurrence_key, submission, status,
                 gates)
                 VALUES(?1, ?2, ?3, ?4, '[]')",
                params![
                    submission.correlation,
                    plan.key,
                    encode(submission)?,
                    encode(&HookSubmissionStatus::Checking)?
                ],
            )
            .map_err(sql)?;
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
        self.hook_write(|tx| {
            let status = reason.map_or(Status::Authorized, |reason| Status::Rejected {
                reason: reason.into(),
            });
            let count = tx
                .execute(
                    "UPDATE hook_submissions
                 SET gates=?2, status=?3
                 WHERE occurrence_key=?1 AND status=?4",
                    params![
                        key,
                        encode(&gates)?,
                        encode(&status)?,
                        encode(&Status::Checking)?
                    ],
                )
                .map_err(sql)?;
            if count != 1 {
                return Err(Error::TransactionInvalid(
                    "submission decision already settled".into(),
                ));
            }
            if reason.is_some() {
                for (fence, receipt) in gates {
                    self.hook_journal().apply(tx, fence, *receipt)?;
                }
            }
            Ok(())
        })
    }

    fn displace_submission(&self, key: &str) -> Result<(), Error> {
        self.hook_write(|tx| self.finish_submission(tx, key, None, None, true))
    }

    fn hook_submission_status(
        &self,
        correlation: &str,
    ) -> Result<Option<crate::hooks::HookSubmissionStatus>, Error> {
        let conn = self.lock()?;
        let status: Option<String> = conn
            .query_row(
                "SELECT status FROM hook_submissions WHERE correlation=?1",
                [correlation],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?;
        status.as_deref().map(decode).transpose()
    }
    fn unfinished_submissions(&self) -> Result<Vec<(String, crate::hooks::HookSubmission)>, Error> {
        use crate::hooks::HookSubmissionStatus as Status;
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare_cached(
                "SELECT occurrence_key, submission
                 FROM hook_submissions
                 WHERE status IN (?1, ?2)
                 ORDER BY occurrence_key",
            )
            .map_err(sql)?;
        stmt.query_map(
            params![encode(&Status::Checking)?, encode(&Status::Authorized)?],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .map_err(sql)?
        .map(|row| {
            let (key, request) = row.map_err(sql)?;
            Ok((key, decode(&request)?))
        })
        .collect()
    }

    fn reserve_hook_occurrence(
        &self,
        plan: &HookOccurrence,
        now: Option<DateTime<Utc>>,
    ) -> Result<(), Error> {
        self.hook_write(|tx| reserve(tx, plan, now, &self.conn.hook_clock))
    }

    fn start_hook_budget(&self, key: &str, now: DateTime<Utc>) -> Result<(), Error> {
        self.hook_write(|tx| {
            tx.execute(
                "UPDATE hook_occurrences
                 SET budget_started_at_utc=?2, budget_clock_owner=?3, budget_clock_tick=?4,
                 last_wall_utc=?2
                 WHERE occurrence_key=?1 AND budget_started_at_utc IS NULL",
                params![
                    key,
                    now.timestamp_millis(),
                    self.conn.hook_clock.owner,
                    self.conn.hook_clock.tick()
                ],
            )
            .map_err(sql)?;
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
        let result = self.hook_write(|tx| {
            let (state, frozen): (u8, String) = tx
                .query_row(
                    "SELECT state,frozen FROM hook_runs WHERE occurrence_key=?1 AND ordinal=?2",
                    params![key, ordinal],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(sql)?;
            if state != 0 {
                return Ok(HookClaimResult::AlreadyClaimed);
            }
            let budget = Budget::read(tx, key)?;
            let remaining = budget.charge(
                tx,
                key,
                &self.conn.hook_clock,
                now.timestamp_millis(),
                monotonic_elapsed_ms,
            )?;
            if remaining == 0 {
                let phase: String = tx
                    .query_row(
                        "SELECT phase FROM hook_occurrences WHERE occurrence_key=?1",
                        [key],
                        |r| r.get(0),
                    )
                    .map_err(sql)?;
                let mut statement = tx
                    .prepare_cached(
                        "SELECT ordinal
                 FROM hook_runs
                 WHERE occurrence_key=?1 AND state=0
                 ORDER BY ordinal",
                    )
                    .map_err(sql)?;
                let pending = statement
                    .query_map([key], |r| r.get::<_, usize>(0))
                    .map_err(sql)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(sql)?;
                drop(statement);
                let stop = decode::<HookPhase>(&phase)? == HookPhase::Stop;
                for item in pending {
                    let skipped = stop && item > ordinal;
                    let disposition = if skipped {
                        HookDisposition::SkippedAfterPriorFailure
                    } else {
                        HookDisposition::PhaseBudgetExhausted
                    };
                    let exhausted = (!skipped)
                        .then(|| encode(&HookOutcome::PhaseBudgetExhausted))
                        .transpose()?;
                    tx.execute(
                        "UPDATE hook_runs
                 SET state=3, outcome=?3, disposition=?4
                 WHERE occurrence_key=?1 AND ordinal=?2 AND state=0",
                        params![key, item, exhausted, encode(&disposition)?],
                    )
                    .map_err(sql)?;
                    self.hook_journal()
                        .append_hook_fact(tx, key, item, Some(disposition))?;
                }
                return Ok(HookClaimResult::BudgetExhausted);
            }
            let rule: FrozenHook = decode(&frozen)?;
            let epoch = tx
                .query_row(
                    "UPDATE hook_runs
                 SET state=1, owner_id=?3, claim_epoch=claim_epoch+1
                 WHERE occurrence_key=?1 AND ordinal=?2 AND state=0
                 RETURNING claim_epoch",
                    params![key, ordinal, owner],
                    |r| r.get(0),
                )
                .map_err(sql)?;
            self.hook_journal()
                .append_hook_fact(tx, key, ordinal, None)?;
            Ok(HookClaimResult::Claimed(HookClaim {
                deadline_ms: remaining.min(rule.deadline_ms),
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
        self.hook_write(|tx| {
            let count = tx
                .execute(
                    "UPDATE hook_runs
                 SET state=2, outcome=?5, evidence=?6
                 WHERE occurrence_key=?1 AND ordinal=?2 AND owner_id=?3 AND claim_epoch=?4 AND
                 state=1",
                    params![
                        fence.occurrence_key,
                        fence.ordinal,
                        fence.owner_id,
                        fence.claim_epoch,
                        encode(outcome)?,
                        evidence.map(encode).transpose()?
                    ],
                )
                .map_err(sql)?;
            if count != 1 {
                return Err(Error::InvalidReference("stale hook claim".into()));
            }
            Budget::read(tx, &fence.occurrence_key)?.charge(
                tx,
                &fence.occurrence_key,
                &self.conn.hook_clock,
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
        self.hook_write(|tx| self.hook_journal().apply(tx, fence, disposition))
    }

    fn retire_hook_run(
        &self,
        key: &str,
        ordinal: usize,
        disposition: HookDisposition,
    ) -> Result<(), Error> {
        self.hook_write(|tx| {
            self.hook_journal()
                .retire_hook_in_tx(tx, key, ordinal, disposition)
        })
    }

    fn recover_hook_owner(&self, key: &str, owner: &str) -> Result<(), Error> {
        self.hook_write(|tx| {
            let phase: String = tx
                .query_row(
                    "SELECT phase FROM hook_occurrences WHERE occurrence_key=?1",
                    [key],
                    |row| row.get(0),
                )
                .map_err(sql)?;
            if matches!(
                decode::<HookPhase>(&phase)?,
                HookPhase::PreToolUse | HookPhase::PostToolUse
            ) || owner.is_empty()
            {
                return Err(Error::InvalidReference(
                    "recovery cannot take a tool hook dispatch claim".into(),
                ));
            }
            tx.execute(
                "UPDATE hook_runs
                 SET outcome=CASE WHEN state=1 THEN ?3 ELSE outcome END, state=2,
                 claim_epoch=claim_epoch+1, owner_id=?2
                 WHERE occurrence_key=?1 AND state IN (1, 2)",
                params![key, owner, encode(&HookOutcome::OutcomeUnknown)?],
            )
            .map_err(sql)?;
            Ok(())
        })
    }

    fn checkpoint_hook_budget(&self, key: &str, now: DateTime<Utc>) -> Result<u64, Error> {
        // Recovery must checkpoint the wall-clock estimate before waiting for
        // readiness. Subsequent time belongs to this writer's monotonic clock;
        // another wall-clock sample cannot grant that wait back to the phase.
        self.hook_write(|tx| {
            Budget::read(tx, key)?.charge(tx, key, &self.conn.hook_clock, now.timestamp_millis(), 0)
        })
    }

    fn read_hook_occurrence(&self, key: &str) -> Result<Option<HookOccurrence>, Error> {
        let connection = self.lock()?;
        let header: Option<(String, Option<String>, Option<String>, u64)> = connection
            .query_row(
                "SELECT phase, attempt_id, turn_id, phase_budget_ms
                 FROM hook_occurrences
                 WHERE occurrence_key=?1",
                [key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(sql)?;
        let Some((phase, attempt, turn, phase_budget_ms)) = header else {
            return Ok(None);
        };
        let mut stmt = connection
            .prepare_cached("SELECT frozen FROM hook_runs WHERE occurrence_key=?1 ORDER BY ordinal")
            .map_err(sql)?;
        let rules = stmt
            .query_map([key], |r| r.get::<_, String>(0))
            .map_err(sql)?
            .map(|row| decode::<FrozenHook>(&row.map_err(sql)?))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(HookOccurrence {
            key: key.into(),
            phase: decode(&phase)?,
            attempt_id: attempt.map(AttemptId::new),
            turn_id: turn.map(rustx_types::runtime::identity::TurnId::new),
            phase_budget_ms,
            rules,
        }))
    }

    fn read_hook_runs(&self, key: &str) -> Result<Vec<HookRun>, Error> {
        let connection = self.lock()?;
        let mut stmt = connection
            .prepare_cached(
                "SELECT frozen, state, outcome, disposition, owner_id, claim_epoch, ordinal
                 FROM hook_runs
                 WHERE occurrence_key=?1
                 ORDER BY ordinal",
            )
            .map_err(sql)?;
        let mut rows = stmt.query([key]).map_err(sql)?;
        let mut runs = vec![];
        while let Some(row) = rows.next().map_err(sql)? {
            let state = match row.get::<_, i64>(1).map_err(sql)? {
                0 => HookRunState::Pending,
                1 => HookRunState::DispatchClaimed,
                2 => HookRunState::ResultRecorded,
                3 => HookRunState::Settled,
                _ => return Err(storage("invalid hook state")),
            };
            let epoch = row.get(5).map_err(sql)?;
            let ordinal = row.get(6).map_err(sql)?;
            let fence = row
                .get::<_, Option<String>>(4)
                .map_err(sql)?
                .map(|owner_id| HookFence {
                    owner_id,
                    ordinal,
                    claim_epoch: epoch,
                    occurrence_key: key.into(),
                });
            runs.push(HookRun {
                fence,
                rule: decode(&row.get::<_, String>(0).map_err(sql)?)?,
                state,
                outcome: row
                    .get::<_, Option<String>>(2)
                    .map_err(sql)?
                    .as_deref()
                    .map(decode)
                    .transpose()?,
                disposition: row
                    .get::<_, Option<String>>(3)
                    .map_err(sql)?
                    .as_deref()
                    .map(decode)
                    .transpose()?,
            });
        }
        Ok(runs)
    }
}

#[cfg(test)]
mod tests;

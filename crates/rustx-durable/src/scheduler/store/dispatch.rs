use super::{
    AdmissionReceipt, DateTime, Definition, Invalid, LastDelivery, OptionalExtension, RRule,
    Result, ScheduleClaim, ScheduleFailure, ScheduleTriggerId, SchedulerStore, SchedulerStoreError,
    SessionId, StoredPayload, TransactionBehavior, Utc, params, read,
};

use crate::scheduler::{
    DeliveryState, DispatchFailure, SchedulePayload, ScheduleTarget, ScheduledTargetReceipt,
};
use rustx_types::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId;

#[cfg(test)]
mod tests;

const ELIGIBLE: &str = "FROM definitions d WHERE active=1 AND NOT EXISTS (
    SELECT 1 FROM dispatches p WHERE p.schedule=d.id AND (p.receipt IS NULL OR d.session IS NOT NULL))";

fn select_occurrence(
    definition: &Definition,
    now: DateTime<Utc>,
    cancelled: &impl Fn() -> bool,
) -> std::result::Result<(DateTime<Utc>, Option<DateTime<Utc>>), String> {
    let due = definition
        .next
        .ok_or("Active schedule has no next occurrence")?;
    let rule = RRule::parse(&definition.rrule)?;
    let selected = rule
        .latest_at_or_before_cancellable(now, cancelled)?
        .map_or(due, |at| at.max(due));
    let next = rule.next_after_cancellable(selected, cancelled)?;
    Ok((selected, next))
}

#[allow(clippy::missing_errors_doc)]
impl SchedulerStore {
    pub fn has_dispatches(&self) -> Result<bool> {
        Ok(self
            .lock()?
            .query_row("SELECT EXISTS(SELECT 1 FROM dispatches)", [], |row| {
                row.get(0)
            })?)
    }

    pub fn next_due(&self) -> Result<Option<DateTime<Utc>>> {
        let seconds: Option<i64> =
            self.lock()?
                .query_row(&format!("SELECT min(d.due) {ELIGIBLE}"), [], |row| {
                    row.get(0)
                })?;
        seconds
            .map(|at| {
                DateTime::from_timestamp(at, 0)
                    .ok_or_else(|| Invalid("Invalid schedule due time".into()))
            })
            .transpose()
    }

    /// Selection, freezing dispatch identity and advancing the recurrence have
    /// one winning commit. A concurrent edit wins either before it or after it.
    pub fn claim_due(
        &self,
        now: DateTime<Utc>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Option<ScheduleClaim>> {
        let mut connection = self.lock()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let record: Option<String> = tx
            .query_row(
                &format!("SELECT d.record {ELIGIBLE} AND d.due<=?1 ORDER BY d.due,d.id LIMIT 1"),
                [now.timestamp()],
                |row| row.get(0),
            )
            .optional()?;
        let Some(record) = record else {
            return Ok(None);
        };
        let mut definition: Definition = serde_json::from_str(&record)?;
        let occurrence = select_occurrence(&definition, now, &cancelled);
        if cancelled() {
            return Err(SchedulerStoreError::Cancelled);
        }
        let (occurrence_utc, next) = match occurrence {
            Ok(value) => value,
            Err(message) => {
                definition.active = false;
                definition.last_error = Some(ScheduleFailure {
                    code: "recurrence_error".into(),
                    message,
                });
                definition.advance(now)?;
                definition.save(&tx)?;
                tx.commit()?;
                self.catalog_changed.send_modify(|()| {});
                return Ok(None);
            }
        };
        let trigger = ScheduleTriggerId {
            schedule_id: definition.id.clone(),
            admission_revision: definition.revision,
            occurrence_utc,
        };
        let target_session_id = definition
            .target
            .session_id()
            .cloned()
            .unwrap_or_else(SessionId::generate);
        let claim = ScheduleClaim {
            trigger,
            target_session_id,
            target: definition.target.clone(),
            context: definition.context.clone(),
            payload: definition.payload.clone(),
        };
        let stored = serde_json::to_string(&claim)?;
        let claim = match claim.resolve(&tx) {
            Err(error @ SchedulerStoreError::UnsupportedWorkflow) => {
                definition.active = false;
                definition.last_error = Some(ScheduleFailure {
                    code: "unsupported_workflow".into(),
                    message: error.to_string(),
                });
                definition.advance(now)?;
                definition.save(&tx)?;
                tx.commit()?;
                self.catalog_changed.send_modify(|()| {});
                return Ok(None);
            }
            result => result?,
        };
        tx.execute(
            "INSERT INTO dispatches(occurrence,schedule,target,claim) VALUES(?1,?2,?3,?4)",
            params![
                claim.trigger.correlation(),
                definition.id.0,
                claim.target_session_id.as_str(),
                stored
            ],
        )?;
        definition.last_claimed = Some(occurrence_utc);
        definition.next = next;
        definition.active = next.is_some();
        definition.advance(now)?;
        definition.save(&tx)?;
        if cancelled() {
            return Err(SchedulerStoreError::Cancelled);
        }
        tx.commit()?;
        Ok(Some(claim))
    }

    /// Read a bounded recovery page. The cursor is internal to one driver pass.
    pub fn dispatches(
        &self,
        after: &str,
        limit: u32,
    ) -> Result<Vec<(ScheduleClaim, Option<AdmissionReceipt>)>> {
        let connection = self.lock()?;
        let mut statement = connection.prepare("SELECT claim, receipt FROM dispatches WHERE occurrence>?1 ORDER BY occurrence LIMIT ?2")?;
        let rows = statement.query_map(params![after, limit], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?;
        let mut page = Vec::new();
        let mut obsolete = Vec::new();
        for row in rows {
            let (claim, receipt) = row?;
            let stored = serde_json::from_str::<ScheduleClaim<StoredPayload>>(&claim)?;
            match stored.resolve(&connection) {
                Err(SchedulerStoreError::UnsupportedWorkflow) => obsolete.push(claim),
                result => page.push((
                    result?,
                    receipt.as_deref().map(serde_json::from_str).transpose()?,
                )),
            }
        }
        drop(statement);
        drop(connection);
        for claim in obsolete {
            let stored = serde_json::from_str::<ScheduleClaim<StoredPayload>>(&claim)?;
            let changed = self.record_dispatch_if(
                &stored,
                Err(DispatchFailure::Permanent(
                    SchedulerStoreError::UnsupportedWorkflow.to_string(),
                )),
                Utc::now(),
                |current| {
                    matches!(
                        (&stored.payload, current),
                        (
                            StoredPayload::Workflow { pinned: old, .. },
                            StoredPayload::Workflow { pinned: active, .. }
                        ) if old == active
                    )
                },
            )?;
            if changed {
                self.catalog_changed.send_modify(|()| {});
            }
        }
        Ok(page)
    }

    pub fn acknowledge(&self, receipt: &AdmissionReceipt, now: DateTime<Utc>) -> Result<()> {
        let mut connection = self.lock()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let occurrence = receipt.trigger.correlation();
        let saved: Option<String> = tx
            .query_row(
                "SELECT claim FROM dispatches WHERE occurrence=?1",
                [&occurrence],
                |row| row.get(0),
            )
            .optional()?;
        let claim = serde_json::from_str::<ScheduleClaim<StoredPayload>>(
            &saved.ok_or_else(|| Invalid("Unknown schedule admission".into()))?,
        )?
        .resolve(&tx)?;
        let valid_target = match (&claim.payload, &receipt.target) {
            (
                SchedulePayload::Prompt { .. },
                ScheduledTargetReceipt::ConversationInbound { message_id, .. },
            ) => *message_id == claim.trigger.message_id(),
            (
                SchedulePayload::Workflow { .. },
                ScheduledTargetReceipt::Workflow { start_id, run_id },
            ) => {
                *start_id == ScheduledWorkflowStartId::for_trigger(&claim.trigger)
                    && run_id.conversation_id == receipt.binding.conversation_id
            }
            _ => false,
        };
        if !valid_target
            || claim.trigger != receipt.trigger
            || claim.target_session_id != receipt.binding.session_id
            || (matches!(claim.target, ScheduleTarget::Session { .. })
                && claim.context.binding != receipt.binding)
        {
            return Err(Invalid("Mismatched schedule admission receipt".into()));
        }
        let committed = tx.execute("UPDATE dispatches SET receipt=?1,error=NULL WHERE occurrence=?2 AND target=?3 AND receipt IS NULL", params![serde_json::to_string(receipt)?, occurrence, receipt.binding.session_id.as_str()])?;
        if committed == 0 {
            let saved: Option<String> = tx
                .query_row(
                    "SELECT receipt FROM dispatches WHERE occurrence=?1 AND receipt IS NOT NULL",
                    [&occurrence],
                    |row| row.get(0),
                )
                .optional()?;
            if saved
                .as_deref()
                .map(serde_json::from_str::<AdmissionReceipt>)
                .transpose()?
                .as_ref()
                != Some(receipt)
            {
                return Err(Invalid("Mismatched schedule admission receipt".into()));
            }
            return Ok(());
        }
        if let Some(mut definition) = read(&tx, &receipt.trigger.schedule_id)?
            && definition
                .last_delivery
                .as_ref()
                .is_none_or(|last| last.scheduled_at < receipt.trigger.occurrence_utc)
        {
            definition.last_delivery = Some(LastDelivery {
                occurrence_id: occurrence,
                scheduled_at: receipt.trigger.occurrence_utc,
                delivered_at: receipt.accepted_at,
                target_session_id: receipt.binding.session_id.clone(),
            });
            if definition.last_error.as_ref().is_some_and(|failure| {
                matches!(
                    failure.code.as_str(),
                    "admission_failed" | "delivery_failed"
                )
            }) {
                definition.last_error = None;
            }
            definition.advance(now)?;
            definition.save(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Persist admission and activation diagnostics separately from the receipt.
    /// A permanent identity failure pauses the current definition without replaying the claim.
    pub fn record_dispatch(
        &self,
        claim: &ScheduleClaim,
        result: std::result::Result<DeliveryState, DispatchFailure>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        self.record_dispatch_if(claim, result, now, |_| true)
    }

    fn record_dispatch_if<P>(
        &self,
        claim: &ScheduleClaim<P>,
        result: std::result::Result<DeliveryState, DispatchFailure>,
        now: DateTime<Utc>,
        applies: impl FnOnce(&StoredPayload) -> bool,
    ) -> Result<bool> {
        let mut connection = self.lock()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let occurrence = claim.trigger.correlation();
        let permanent = matches!(result, Err(DispatchFailure::Permanent(_)));
        let finished = result == Ok(DeliveryState::Finished);
        let message = result.err().map(|error| match error {
            DispatchFailure::Retry(message) | DispatchFailure::Permanent(message) => message,
        });
        let acknowledged: Option<bool> = tx.query_row(
            "UPDATE dispatches SET error=?1 WHERE occurrence=?2 AND (error IS NOT ?1 OR ?3) RETURNING receipt IS NOT NULL",
            params![message, occurrence, permanent], |row| row.get(0),
        ).optional()?;
        let mut changed = false;
        if let Some(acknowledged) = acknowledged
            && let Some(mut definition) = read(&tx, &claim.trigger.schedule_id)?
            && applies(&definition.payload)
            && definition.target == claim.target
            && definition.context == claim.context
            && definition.last_claimed == Some(claim.trigger.occurrence_utc)
            && definition.last_error.as_ref().is_none_or(|error| {
                matches!(error.code.as_str(), "admission_failed" | "delivery_failed")
            })
        {
            if permanent {
                definition.active = false;
            }
            definition.last_error = message.map(|message| ScheduleFailure {
                code: if acknowledged {
                    "delivery_failed"
                } else {
                    "admission_failed"
                }
                .into(),
                message,
            });
            definition.advance(now)?;
            definition.save(&tx)?;
            changed = true;
        }
        if permanent || finished {
            tx.execute(
                "DELETE FROM dispatches WHERE occurrence=?1 AND (receipt IS NOT NULL OR ?2)",
                params![occurrence, permanent],
            )?;
        }
        tx.commit()?;
        Ok(changed)
    }

    pub fn fixed_targets(&self, after: &str, limit: u32) -> Result<Vec<SessionId>> {
        let connection = self.lock()?;
        let mut statement = connection.prepare(
            "WITH RECURSIVE targets(id) AS (
                VALUES(?1)
                UNION ALL
                SELECT (
                    SELECT session FROM definitions INDEXED BY schedule_fixed_target
                    WHERE session > targets.id AND record->>'$.last_error.code' IS NOT 'missing_target'
                    UNION ALL
                    SELECT target FROM dispatches WHERE target > targets.id
                    ORDER BY 1 LIMIT 1
                ) FROM targets WHERE id IS NOT NULL
            ) SELECT id FROM targets WHERE id > ?1 LIMIT ?2",
        )?;
        let rows = statement.query_map(params![after, limit], |row| row.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_value(serde_json::Value::String(row?))?))
            .collect()
    }

    /// Catalog retirement is a definitive missing-target failure, including
    /// for a reserved `new_once` Session whose creation receipt was lost.
    pub fn target_deleted(&self, session: &SessionId, now: DateTime<Utc>) -> Result<bool> {
        let mut connection = self.lock()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let records: Vec<String> = tx
            .prepare("SELECT record FROM definitions WHERE session=?1")?
            .query_map([session.as_str()], |row| row.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        let mut changed = false;
        for record in records {
            let mut definition: Definition = serde_json::from_str(&record)?;
            if definition
                .last_error
                .as_ref()
                .is_some_and(|error| error.code == "missing_target")
                && !definition.active
            {
                continue;
            }
            definition.active = false;
            definition.last_error = Some(ScheduleFailure {
                code: "missing_target".into(),
                message: format!(
                    "Target Session {session} was deleted. Set a new target to resume."
                ),
            });
            definition.advance(now)?;
            definition.save(&tx)?;
            changed = true;
        }
        let removed = tx.execute("DELETE FROM dispatches WHERE target=?1", [session.as_str()])?;
        tx.commit()?;
        Ok(changed || removed > 0)
    }
}

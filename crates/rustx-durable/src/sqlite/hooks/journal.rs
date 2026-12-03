//! Hook Journal facts and disposition receipts inside native transactions.
use super::{Error, HookClock, decode, encode, reserve, sql, storage};
use crate::hooks::{FrozenHook, HookFence};
use chrono::Utc;
use rusqlite::{Transaction, params};
use rustx_types::events::types::RuntimeEvent;
use rustx_types::hooks::{HookDisposition, HookOutcome, HookPhase};
use rustx_types::runtime::identity::{AttemptId, ConversationId};

pub(in crate::sqlite) struct HookJournal<'a> {
    pub guard: &'a crate::sqlite::event_insert::Guard,
    pub conversation_id: &'a ConversationId,
}

impl HookJournal<'_> {
    pub(in crate::sqlite) fn stop_transition(
        &self,
        tx: &Transaction<'_>,
        attempt: &AttemptId,
        boundary: Option<crate::hooks::StopBoundary>,
    ) -> Result<(), Error> {
        use rustx_types::events::types::{EVENT_SCHEMA_VERSION, RuntimeEventEnvelope};
        crate::sqlite::journal::persist_event_tx(
            self.guard,
            tx,
            self.conversation_id,
            RuntimeEventEnvelope {
                schema_version: EVENT_SCHEMA_VERSION,
                event_id: rustx_types::runtime::identity::EventId::new(""),
                sequence: 0,
                tool_occurrence: None,
                observation: None,
                conversation_id: self.conversation_id.clone(),
                attempt_id: Some(attempt.clone()),
                turn_id: None,
                timestamp: Utc::now(),
                event: RuntimeEvent::HookStopBoundary {
                    boundary: boundary.map(Box::new),
                },
            },
        )?;
        Ok(())
    }

    pub(super) fn append_hook_fact(
        &self,
        tx: &Transaction<'_>,
        key: &str,
        ordinal: usize,
        disposition: Option<HookDisposition>,
    ) -> Result<(), Error> {
        use rustx_types::events::types::{
            EVENT_SCHEMA_VERSION, RuntimeEvent, RuntimeEventEnvelope,
        };
        use rustx_types::runtime::identity::{AttemptId, EventId, TurnId};
        let (phase, attempt, turn, frozen, outcome, evidence): (
            String,
            Option<String>,
            Option<String>,
            String,
            Option<String>,
            Option<String>,
        ) = tx
            .query_row(
                "SELECT phase, attempt_id, turn_id, frozen, outcome, evidence
                 FROM hook_occurrences
                 JOIN hook_runs USING(occurrence_key)
                 WHERE occurrence_key=?1 AND ordinal=?2",
                params![key, ordinal],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .map_err(sql)?;
        let rule: FrozenHook = decode(&frozen)?;
        let run_id =
            blake3::hash(encode(&(self.conversation_id.as_str(), key, ordinal))?.as_bytes())
                .to_hex()
                .to_string();
        let ledger_position = rule
            .ledger_anchor
            .as_ref()
            .map(|id| {
                tx.query_row(
                    "SELECT position FROM message_ledger WHERE message_id=?1",
                    [id.as_str()],
                    |row| row.get::<_, u64>(0),
                )
                .map_err(sql)
            })
            .transpose()?;
        let run = rustx_types::hooks::HookRunIdentity {
            ledger_position,
            run_id: run_id.clone(),
            phase: decode(&phase)?,
            scoped_rule_id: rule.scoped_rule_id,
            tool_call_id: rule.tool_call_id,
        };
        let event = if let Some(disposition) = disposition {
            RuntimeEvent::HookRunSettled {
                evidence: evidence.as_deref().map(decode).transpose()?,
                run,
                outcome: outcome.as_deref().map(decode).transpose()?,
                disposition,
            }
        } else {
            RuntimeEvent::HookRunStarted {
                run,
                input: rule.input,
            }
        };
        let event_id = EventId::new(format!("hook:{run_id}:{}", event.as_ref()));
        crate::sqlite::journal::persist_event_tx(
            self.guard,
            tx,
            self.conversation_id,
            RuntimeEventEnvelope {
                schema_version: EVENT_SCHEMA_VERSION,
                event_id,
                sequence: 0,
                tool_occurrence: None,
                observation: None,
                conversation_id: self.conversation_id.clone(),
                attempt_id: attempt.map(AttemptId::new),
                turn_id: turn.map(TurnId::new),
                timestamp: Utc::now(),
                event,
            },
        )?;
        Ok(())
    }

    pub(in crate::sqlite) fn retire_hook_in_tx(
        &self,
        tx: &Transaction<'_>,
        key: &str,
        ordinal: usize,
        disposition: HookDisposition,
    ) -> Result<(), Error> {
        // Physical cleanup of an in-flight handler remains with its backend. The
        // caller must settle that owner before recording a live terminal here.
        let changed = tx
            .execute(
                "UPDATE hook_runs
                 SET state=3, claim_epoch=claim_epoch+1, outcome=CASE WHEN state=1 THEN ?3 ELSE
                 outcome END, disposition=?4
                 WHERE occurrence_key=?1 AND ordinal=?2 AND state<3",
                params![
                    key,
                    ordinal,
                    encode(&HookOutcome::OutcomeUnknown)?,
                    encode(&disposition)?
                ],
            )
            .map_err(sql)?;
        if changed != 0 {
            self.append_hook_fact(tx, key, ordinal, Some(disposition))?;
        }
        Ok(())
    }

    pub(super) fn apply(
        &self,
        tx: &Transaction<'_>,
        fence: &HookFence,
        disposition: HookDisposition,
    ) -> Result<(), Error> {
        let count = tx
            .execute(
                "UPDATE hook_runs
                 SET state=3, disposition=?5
                 WHERE occurrence_key=?1 AND ordinal=?2 AND owner_id=?3 AND claim_epoch=?4 AND
                 state=2",
                params![
                    fence.occurrence_key,
                    fence.ordinal,
                    fence.owner_id,
                    fence.claim_epoch,
                    encode(&disposition)?
                ],
            )
            .map_err(sql)?;
        if count != 1 {
            return Err(Error::InvalidReference("stale hook application".into()));
        }
        self.append_hook_fact(tx, &fence.occurrence_key, fence.ordinal, Some(disposition))
    }

    pub(in crate::sqlite) fn commit_batch(
        &self,
        tx: &Transaction<'_>,
        messages: &[crate::sqlite::MessageBlock],
        hooks: crate::hooks::ToolBatchHooks<'_>,
        clock: &HookClock,
    ) -> Result<(), Error> {
        use crate::hooks::ToolBatchHooks;
        match hooks {
            ToolBatchHooks::None => Ok(()),
            ToolBatchHooks::Repair(attempt) => self.retire_tool_hooks(tx, attempt, false),
            ToolBatchHooks::Live {
                pre,
                gates,
                observations,
                cancelled,
                now,
            } => {
                for (fence, disposition) in gates {
                    let rule = pre
                        .filter(|plan| {
                            plan.key == fence.occurrence_key && plan.phase == HookPhase::PreToolUse
                        })
                        .and_then(|p| p.rules.get(fence.ordinal))
                        .ok_or_else(|| storage("gate receipt belongs to a different batch"))?;
                    let result = messages
                        .iter()
                        .find_map(|m| match m {
                            crate::sqlite::MessageBlock::Tool(tool)
                                if Some(&tool.tool_call_id) == rule.tool_call_id.as_ref()
                                    && rule.ledger_anchor.as_ref()
                                        == Some(&tool.occurrence.assistant_message_id) =>
                            {
                                Some(&tool.result.status)
                            }
                            _ => None,
                        })
                        .ok_or_else(|| storage("gate receipt has no canonical result"))?;
                    let disposition = if matches!(
                        result,
                        rustx_types::tools::types::ToolExecutionStatus::Cancelled {
                            phase: rustx_types::tools::types::ToolCancellationPhase::BeforeStart,
                            ..
                        }
                    ) {
                        HookDisposition::DisplacedByCancellation
                    } else {
                        if *disposition == HookDisposition::Denied
                            && !matches!(
                                result,
                                rustx_types::tools::types::ToolExecutionStatus::Denied { .. }
                            )
                        {
                            return Err(storage("gate veto does not own a canonical denial"));
                        }
                        *disposition
                    };
                    self.apply(tx, fence, disposition)?;
                }
                if let Some(plan) = pre {
                    // Mutation binding can fail before an otherwise matched gate becomes runnable.
                    for ordinal in 0..plan.rules.len() {
                        self.retire_hook_in_tx(
                            tx,
                            &plan.key,
                            ordinal,
                            if cancelled {
                                HookDisposition::DisplacedByCancellation
                            } else {
                                HookDisposition::SkippedByNativePolicy
                            },
                        )?;
                    }
                }
                if let Some(plan) = observations {
                    if plan.phase != HookPhase::PostToolUse || plan.rules.iter().any(|rule| {
                        !messages.iter().any(|message|matches!(message, crate::sqlite::MessageBlock::Tool(tool) if Some(&tool.tool_call_id)==rule.tool_call_id.as_ref()))
                    }) { return Err(Error::InvalidReference("observer outside its native result batch".into())); }
                    reserve(tx, plan, Some(now), clock)?;
                    if cancelled {
                        for ordinal in 0..plan.rules.len() {
                            self.retire_hook_in_tx(
                                tx,
                                &plan.key,
                                ordinal,
                                HookDisposition::DisplacedByCancellation,
                            )?;
                        }
                    }
                }
                Ok(())
            }
        }
    }

    pub(in crate::sqlite) fn retire_stop(
        &self,
        tx: &Transaction<'_>,
        attempt: &AttemptId,
        disposition: HookDisposition,
        terminal: bool,
    ) -> Result<(), Error> {
        let frontier = crate::sqlite::recovery_frontier::read(tx)?;
        let Some(mut boundary) = frontier
            .stop_boundary
            .clone()
            .filter(|b| &b.attempt_id == attempt)
        else {
            return Ok(());
        };
        let mut stmt = tx
            .prepare_cached(
                "SELECT ordinal, state, owner_id, claim_epoch
                 FROM hook_runs
                 WHERE occurrence_key=?1 AND state<3
                 ORDER BY ordinal",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([&boundary.key], |r| {
                Ok((
                    r.get::<_, usize>(0)?,
                    r.get::<_, u64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, u64>(3)?,
                ))
            })
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        drop(stmt);
        for (ordinal, state, owner, epoch) in rows {
            if state == 2 {
                let fence = HookFence {
                    occurrence_key: boundary.key.clone(),
                    ordinal,
                    claim_epoch: epoch,
                    owner_id: owner.ok_or_else(|| storage("missing hook owner"))?,
                };
                self.apply(tx, &fence, disposition)?;
            } else {
                self.retire_hook_in_tx(tx, &boundary.key, ordinal, disposition)?;
            }
        }
        // Hook journal append advanced the frontier in this transaction.

        let spent = boundary.state != crate::hooks::StopBoundaryState::PendingHooks;
        boundary.state = crate::hooks::StopBoundaryState::Spent;
        self.stop_transition(tx, attempt, (!terminal && spent).then_some(boundary))
    }
    pub fn retire_tool_hooks(
        &self,
        tx: &Transaction<'_>,
        attempt: &AttemptId,
        cancelled: bool,
    ) -> Result<(), Error> {
        let mut stmt = tx
            .prepare_cached(
                "SELECT o.occurrence_key, r.ordinal, o.phase, r.state
                 FROM hook_occurrences o INDEXED BY hook_occurrence_attempt
                 CROSS
                 JOIN hook_runs r USING(occurrence_key)
                 WHERE o.attempt_id=?1 AND r.state<3 AND o.phase IN (?2, ?3)",
            )
            .map_err(sql)?;
        let mut rows = stmt
            .query_map(
                params![
                    attempt.as_str(),
                    encode(&HookPhase::PreToolUse)?,
                    encode(&HookPhase::PostToolUse)?
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, usize>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                },
            )
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        drop(stmt);
        rows.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        for (key, ordinal, phase, state) in rows {
            let known_observer =
                state == 2 && decode::<HookPhase>(&phase)? == HookPhase::PostToolUse;
            let disposition = match (cancelled, known_observer) {
                (true, true) => HookDisposition::ObservedBeforeAttemptTerminal,
                (false, true) => HookDisposition::RecordedBeforeRecoveryTerminal,
                (true, false) => HookDisposition::DisplacedByCancellation,
                (false, false) => HookDisposition::DisplacedByRecoveryTerminal,
            };
            self.retire_hook_in_tx(tx, &key, ordinal, disposition)?;
        }
        Ok(())
    }
}

pub(in crate::sqlite) fn before_attempt_terminal(
    journal: &HookJournal<'_>,
    tx: &Transaction<'_>,
    event: &RuntimeEvent,
) -> Result<(), Error> {
    let stop_disposition = match event {
        RuntimeEvent::AttemptCancelled { attempt_id, .. } => {
            Some((attempt_id, HookDisposition::DisplacedByCancellation))
        }
        RuntimeEvent::AttemptCompleted { attempt_id, .. } => {
            Some((attempt_id, HookDisposition::Applied))
        }
        RuntimeEvent::AttemptFailed { attempt_id, .. }
        | RuntimeEvent::AttemptTimedOut { attempt_id, .. }
        | RuntimeEvent::AttemptLimitExceeded { attempt_id, .. } => {
            Some((attempt_id, HookDisposition::DisplacedByRecoveryTerminal))
        }
        _ => None,
    };
    if let Some((attempt, disposition)) = stop_disposition {
        journal.retire_stop(tx, attempt, disposition, true)?;
    }
    match event {
        RuntimeEvent::AttemptCancelled { attempt_id, .. } => {
            journal.retire_tool_hooks(tx, attempt_id, true)
        }
        RuntimeEvent::AttemptFailed { attempt_id, .. }
        | RuntimeEvent::AttemptCompleted { attempt_id, .. }
        | RuntimeEvent::AttemptTimedOut { attempt_id, .. }
        | RuntimeEvent::AttemptLimitExceeded { attempt_id, .. } => {
            journal.retire_tool_hooks(tx, attempt_id, false)
        }
        _ => Ok(()),
    }
}

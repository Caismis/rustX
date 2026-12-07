//! Hook Journal facts and disposition receipts inside native transactions.
use super::{
    Error, HookClock, RunRecord, encode, occurrence_of, reserve, run_of, runs_of, storage,
};
use crate::hooks::HookFence;
use chrono::Utc;
use rusqlite::Transaction;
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
        use rustx_types::events::types::RuntimeEventEnvelope;
        crate::sqlite::journal::persist_event_tx(
            self.guard,
            tx,
            self.conversation_id,
            RuntimeEventEnvelope {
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

    /// Append the Started or Settled fact of one run, reading its frozen rule
    /// and the occurrence it belongs to from the task records.
    pub(super) fn append_hook_fact(
        &self,
        tx: &Transaction<'_>,
        key: &str,
        ordinal: usize,
        disposition: Option<HookDisposition>,
    ) -> Result<(), Error> {
        use rustx_types::events::types::{RuntimeEvent, RuntimeEventEnvelope};
        use rustx_types::runtime::identity::EventId;
        let record = occurrence_of(tx, key)?;
        let (run, _) = run_of(tx, key, ordinal)?
            .ok_or_else(|| storage("missing hook run for its journal fact"))?;
        let RunRecord {
            rule,
            outcome,
            evidence,
            ..
        } = run;
        let evidence = evidence.map(Box::new);
        let run_id =
            blake3::hash(encode(&(self.conversation_id.as_str(), key, ordinal))?.as_bytes())
                .to_hex()
                .to_string();
        let ledger_position = rule
            .ledger_anchor
            .as_ref()
            .map(|id| {
                tx.query_row(
                    "SELECT message_ordinal FROM conversation_entries WHERE message_id=?1",
                    [id.as_str()],
                    |row| row.get::<_, u64>(0),
                )
                .map_err(super::sql)
            })
            .transpose()?;
        let run = rustx_types::hooks::HookRunIdentity {
            ledger_position,
            run_id: run_id.clone(),
            phase: record.plan.phase,
            scoped_rule_id: rule.scoped_rule_id,
            tool_call_id: rule.tool_call_id,
        };
        let event = if let Some(disposition) = disposition {
            RuntimeEvent::HookRunSettled {
                evidence,
                run,
                outcome,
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
                event_id,
                sequence: 0,
                tool_occurrence: None,
                observation: None,
                conversation_id: self.conversation_id.clone(),
                attempt_id: record.plan.attempt_id.clone(),
                turn_id: record.plan.turn_id.clone(),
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
        let changed = super::update_run(
            tx,
            key,
            ordinal,
            |run| run.state < 3,
            |run| {
                if run.state == 1 {
                    run.outcome = Some(HookOutcome::OutcomeUnknown);
                }
                run.state = 3;
                run.epoch = run.epoch.saturating_add(1);
                run.disposition = Some(disposition);
                Ok(())
            },
        )?;
        if changed {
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
        let changed = super::update_run(
            tx,
            &fence.occurrence_key,
            fence.ordinal,
            |run| {
                run.state == 2
                    && run.owner.as_deref() == Some(fence.owner_id.as_str())
                    && run.epoch == fence.claim_epoch
            },
            |run| {
                run.state = 3;
                run.disposition = Some(disposition);
                Ok(())
            },
        )?;
        if !changed {
            return Err(Error::InvalidReference("stale hook application".into()));
        }
        self.append_hook_fact(tx, &fence.occurrence_key, fence.ordinal, Some(disposition))
    }

    pub(in crate::sqlite) fn commit_batch(
        &self,
        tx: &Transaction<'_>,
        messages: &[crate::sqlite::MessageBlock],
        hooks: &crate::hooks::ToolBatchHooks,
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
                        .as_ref()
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
                            if *cancelled {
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
                    reserve(tx, plan, Some(*now), clock)?;
                    if *cancelled {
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
        for (ordinal, run) in runs_of(tx, &boundary.key)? {
            if run.state >= 3 {
                continue;
            }
            if run.state == 2 {
                let fence = run
                    .fence(&boundary.key, ordinal)
                    .ok_or_else(|| storage("missing hook owner"))?;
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
    /// Retire every open tool-phase run of one Attempt. Occurrences are found
    /// by the attempt in their record, in the same ordered pass as before.
    pub fn retire_tool_hooks(
        &self,
        tx: &Transaction<'_>,
        attempt: &AttemptId,
        cancelled: bool,
    ) -> Result<(), Error> {
        let conversation = self.conversation_id.clone();
        let mut statement = tx
            .prepare_cached(
                "SELECT task_key, record FROM tasks
                 WHERE conversation_id=(SELECT id FROM conversations WHERE key=?1) AND kind=?2 AND status<>'terminal'
                   AND json_extract(record,'$.plan.attempt_id')=?3
                   AND json_extract(record,'$.plan.phase') IN (?4,?5)
                 ORDER BY task_key",
            )
            .map_err(super::sql)?;
        let rows = statement
            .query_map(
                rusqlite::params![
                    conversation.as_str(),
                    super::OCCURRENCE_KIND,
                    attempt.as_str(),
                    phase_name(HookPhase::PreToolUse),
                    phase_name(HookPhase::PostToolUse)
                ],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .map_err(super::sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(super::sql)?;
        drop(statement);
        let mut plans = Vec::with_capacity(rows.len());
        for (key, _) in rows {
            let phase = occurrence_of(tx, &key)?.plan.phase;
            plans.push((key, phase));
        }
        for (key, phase) in plans {
            for (ordinal, run) in runs_of(tx, &key)? {
                if run.state >= 3 {
                    continue;
                }
                let known_observer = run.state == 2 && phase == HookPhase::PostToolUse;
                let disposition = match (cancelled, known_observer) {
                    (true, true) => HookDisposition::ObservedBeforeAttemptTerminal,
                    (false, true) => HookDisposition::RecordedBeforeRecoveryTerminal,
                    (true, false) => HookDisposition::DisplacedByCancellation,
                    (false, false) => HookDisposition::DisplacedByRecoveryTerminal,
                };
                self.retire_hook_in_tx(tx, &key, ordinal, disposition)?;
            }
        }
        Ok(())
    }
}

/// The phase name as it appears inside the occurrence record's JSON.
fn phase_name(phase: HookPhase) -> String {
    match phase {
        HookPhase::SessionStart => "session_start",
        HookPhase::UserPromptSubmit => "user_prompt_submit",
        HookPhase::PreToolUse => "pre_tool_use",
        HookPhase::PostToolUse => "post_tool_use",
        HookPhase::Stop => "stop",
    }
    .into()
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

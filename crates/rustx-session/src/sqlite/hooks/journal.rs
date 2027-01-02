use super::{
    Error, HookClock, RunRecord, encode, occurrence_of, reserve, run_of, runs_of, storage,
};
use crate::hooks::HookFence;
use chrono::Utc;
use rustx_events::types::RuntimeEvent;
use rustx_identity::{AttemptId, ConversationId};
use rustx_transcript::hooks::{HookDisposition, HookOutcome, HookPhase};

pub(in crate::sqlite) struct HookJournal<'a> {
    pub guard: &'a crate::sqlite::ConnectionOwner,
    pub conversation_id: &'a ConversationId,
}

impl HookJournal<'_> {
    pub(in crate::sqlite) fn stop_transition(
        &self,
        tx: &crate::sqlite::WriteTx<'_, '_>,
        attempt: &AttemptId,
        boundary: Option<rustx_transcript::hooks::StopBoundary>,
    ) -> Result<(), Error> {
        use rustx_events::types::RuntimeEventEnvelope;
        crate::sqlite::journal::persist_event_tx(
            self.guard,
            tx,
            self.conversation_id,
            RuntimeEventEnvelope {
                event_id: rustx_identity::EventId::new(""),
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
        tx: &crate::sqlite::WriteTx<'_, '_>,
        key: &str,
        ordinal: usize,
        disposition: Option<HookDisposition>,
    ) -> Result<(), Error> {
        use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
        use rustx_identity::EventId;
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
        let run = rustx_transcript::hooks::HookRunIdentity {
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
        tx: &crate::sqlite::WriteTx<'_, '_>,
        key: &str,
        ordinal: usize,
        disposition: HookDisposition,
    ) -> Result<(), Error> {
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
        tx: &crate::sqlite::WriteTx<'_, '_>,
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
        tx: &crate::sqlite::WriteTx<'_, '_>,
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
                        rustx_transcript::tools::types::ToolExecutionStatus::Cancelled {
                            phase:
                                rustx_transcript::tools::types::ToolCancellationPhase::BeforeStart,
                            ..
                        }
                    ) {
                        HookDisposition::DisplacedByCancellation
                    } else {
                        if *disposition == HookDisposition::Denied
                            && !matches!(
                                result,
                                rustx_transcript::tools::types::ToolExecutionStatus::Denied { .. }
                            )
                        {
                            return Err(storage("gate veto does not own a canonical denial"));
                        }
                        *disposition
                    };
                    self.apply(tx, fence, disposition)?;
                }
                if let Some(plan) = pre {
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
        tx: &crate::sqlite::WriteTx<'_, '_>,
        attempt: &AttemptId,
        disposition: HookDisposition,
        terminal: bool,
    ) -> Result<(), Error> {
        let Some(mut boundary) =
            crate::sqlite::work::stop_boundary(tx)?.filter(|b| &b.attempt_id == attempt)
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

        let spent = boundary.state != rustx_transcript::hooks::StopBoundaryState::PendingHooks;
        boundary.state = rustx_transcript::hooks::StopBoundaryState::Spent;
        self.stop_transition(tx, attempt, (!terminal && spent).then_some(boundary))
    }
    /// Only active rules can require settlement at the Attempt boundary.
    pub fn retire_tool_hooks(
        &self,
        tx: &crate::sqlite::WriteTx<'_, '_>,
        attempt: &AttemptId,
        cancelled: bool,
    ) -> Result<(), Error> {
        let mut statement = tx
            .prepare_cached(
                "SELECT task_key,record->>'$.state' FROM tasks INDEXED BY tasks_open
             WHERE conversation_id=rustx_conversation_row() AND kind=?1 AND status<>'terminal'
             ORDER BY due_at,task_key",
            )
            .map_err(super::sql)?;
        let mut open = std::collections::BTreeMap::<String, Vec<(usize, u8)>>::new();
        let mut rows = statement.query([super::RUN_KIND]).map_err(super::sql)?;
        while let Some(row) = rows.next().map_err(super::sql)? {
            let id: String = row.get(0).map_err(super::sql)?;
            let (key, ordinal) = super::run_identity(&id)?;
            open.entry(key.to_owned())
                .or_default()
                .push((ordinal, row.get(1).map_err(super::sql)?));
        }
        drop(rows);
        for (key, runs) in open {
            let plan = occurrence_of(tx, &key)?.plan;
            if plan.attempt_id.as_ref() != Some(attempt)
                || !matches!(plan.phase, HookPhase::PreToolUse | HookPhase::PostToolUse)
            {
                continue;
            }
            for (ordinal, state) in runs {
                let known_observer = state == 2 && plan.phase == HookPhase::PostToolUse;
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

pub(in crate::sqlite) fn before_attempt_terminal(
    journal: &HookJournal<'_>,
    tx: &crate::sqlite::WriteTx<'_, '_>,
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

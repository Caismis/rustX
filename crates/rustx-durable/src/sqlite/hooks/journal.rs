use super::{Error, HookClock, RunRecord, occurrence_of, reserve, run_of, runs_of, storage};
use crate::hooks::HookFence;
use crate::model::snapshot::RequestSnapshot;
use crate::sqlite::request::snapshot::{load_request_snapshot, require_started_request_tx};
use chrono::Utc;
use rusqlite::Transaction;
use rustx_types::events::types::RuntimeEvent;
use rustx_types::hooks::{HookDisposition, HookOutcome, HookPhase};
use rustx_types::model::input::{
    HookContextCandidate, HookContextReason as Reason, HookContextRecord, RequestOnlyModelContext,
};
use rustx_types::model::projected::FrozenModelInput;
use rustx_types::runtime::identity::{AttemptId, ConversationId};

fn hook_inputs(snapshot: &RequestSnapshot) -> impl Iterator<Item = (&str, &str)> {
    let count = snapshot
        .hook_context
        .iter()
        .filter(|record| record.included())
        .count();
    let end = snapshot.input.len();
    (end.saturating_sub(count)..end).filter_map(|index| match snapshot.input.get(index)? {
        FrozenModelInput::RequestOnly(RequestOnlyModelContext::HookContext { run_id, text }) => {
            Some((run_id.as_str(), text.as_str()))
        }
        _ => None,
    })
}

pub(in crate::sqlite) fn validate_request_hook_retry(
    tx: &Transaction<'_>,
    conversation: &ConversationId,
    snapshot: &RequestSnapshot,
) -> Result<(), Error> {
    let invalid = || Error::InvalidReference("retry changed frozen hook context".into());
    let mut identity = snapshot.identity.clone();
    identity.retry_number -= 1;
    let id = identity.request_id();
    let previous = if snapshot
        .hook_context
        .iter()
        .any(HookContextRecord::included)
    {
        std::sync::Arc::new(load_request_snapshot(tx, conversation, &id)?)
    } else {
        let (metadata, _, _) = require_started_request_tx(tx, conversation, &id)?;
        metadata.0
    };
    if previous.hook_context.len() != snapshot.hook_context.len() {
        return Err(invalid());
    }
    let mut dropped = false;
    let mut retained = 0;
    for (prior, current) in previous.hook_context.iter().zip(&snapshot.hook_context) {
        if !prior.included() {
            if current != prior {
                return Err(invalid());
            }
            continue;
        }
        if current.run_id != prior.run_id || current.rendered_bytes != prior.rendered_bytes {
            return Err(invalid());
        }
        match current.reason {
            Reason::Included if !dropped => retained += 1,
            Reason::RecoveryLimit => dropped = true,
            _ => return Err(invalid()),
        }
    }
    if !hook_inputs(snapshot).eq(hook_inputs(&previous).take(retained)) {
        return Err(invalid());
    }
    Ok(())
}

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
        let run_id = record.plan.run_id(self.conversation_id, ordinal);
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

    pub(in crate::sqlite) fn settle_request_hooks(
        &self,
        tx: &Transaction<'_>,
        snapshot: &RequestSnapshot,
    ) -> Result<(), Error> {
        let invalid = || {
            Error::InvalidReference("request hook context differs from recorded outcomes".into())
        };
        let mut records = snapshot.hook_context.iter();
        let mut inputs = hook_inputs(snapshot);
        for plan in super::open_plans(tx)? {
            if plan.phase != HookPhase::BeforeModelRequest
                || plan.attempt_id.as_ref() != Some(&snapshot.identity.attempt_id)
                || plan.turn_id.as_ref() != Some(&snapshot.identity.turn)
            {
                continue;
            }
            let runs = runs_of(tx, &plan.key)?;
            if runs.len() != plan.rules.len() {
                return Err(invalid());
            }
            for (index, (ordinal, run)) in runs.into_iter().enumerate() {
                let record = records.next().ok_or_else(invalid)?;
                if ordinal != index
                    || run.state != 2
                    || record.run_id != plan.run_id(self.conversation_id, ordinal)
                {
                    return Err(invalid());
                }
                let fence = run.fence(&plan.key, ordinal).ok_or_else(invalid)?;
                let outcome = run.outcome.ok_or_else(invalid)?;
                let exhausted = matches!(outcome, HookOutcome::PhaseBudgetExhausted);
                let candidate = HookContextCandidate {
                    run_id: record.run_id.clone(),
                    scoped_rule_id: run.rule.scoped_rule_id,
                    text: match outcome {
                        HookOutcome::Returned {
                            reply: rustx_types::hooks::HookDecision::AdditionalContext { text },
                        } => Some(text),
                        _ => None,
                    },
                };
                let rendered = candidate.rendered_text();
                if record.rendered_bytes != rendered.as_ref().map_or(0, String::len) {
                    return Err(invalid());
                }
                let disposition = match (rendered, record.reason) {
                    (Some(text), Reason::Included)
                        if inputs.next() == Some((&record.run_id, &text)) =>
                    {
                        HookDisposition::Included
                    }
                    (
                        Some(_),
                        Reason::InputLimit | Reason::StepLimit | Reason::ContributionLimit,
                    ) => HookDisposition::Omitted,
                    (None, Reason::NoContext) if record.tokens == 0 => {
                        if exhausted {
                            HookDisposition::PhaseBudgetExhausted
                        } else {
                            HookDisposition::Observed
                        }
                    }
                    _ => return Err(invalid()),
                };
                self.apply(tx, &fence, disposition)?;
            }
        }
        if records.next().is_some() || inputs.next().is_some() {
            return Err(invalid());
        }
        Ok(())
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
            ToolBatchHooks::Repair(attempt) => self.retire_attempt_hooks(tx, attempt, false, false),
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

        let spent = boundary.state != crate::hooks::StopBoundaryState::PendingHooks;
        boundary.state = crate::hooks::StopBoundaryState::Spent;
        self.stop_transition(tx, attempt, (!terminal && spent).then_some(boundary))
    }
    fn retire_attempt_hooks(
        &self,
        tx: &Transaction<'_>,
        attempt: &AttemptId,
        cancelled: bool,
        terminal: bool,
    ) -> Result<(), Error> {
        for plan in super::open_plans(tx)? {
            let eligible = matches!(plan.phase, HookPhase::PreToolUse | HookPhase::PostToolUse)
                || (terminal && plan.phase == HookPhase::BeforeModelRequest);
            if !eligible || plan.attempt_id.as_ref() != Some(attempt) {
                continue;
            }
            let (key, phase) = (plan.key, plan.phase);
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
        journal.retire_attempt_hooks(
            tx,
            attempt,
            disposition == HookDisposition::DisplacedByCancellation,
            true,
        )?;
    }
    Ok(())
}

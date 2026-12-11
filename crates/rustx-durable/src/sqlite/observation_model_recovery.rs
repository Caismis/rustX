//! Indexed Journal joins for the transcript's logical model steps.
use std::collections::{BTreeMap, BTreeSet};

use rustx_types::events::types::{AttemptFailure, RuntimeEvent, RuntimeEventEnvelope};
use rustx_types::model::snapshot::{ModelRequestOwner, RequestIdentity};
use rustx_types::runtime::identity::{AttemptId, MessageId, RequestId, TurnId};
use rustx_types::runtime::types::{CancellationReason, RuntimeError};

use super::statements::FixedStatements;
use super::{Connection, ConversationStoreError, OptionalExtension, params, storage};
use crate::observation::model_recovery::{
    AbortedAssistantDraft, AbortedDraftProvenance, ModelRecoveryView, ModelRetryChain,
    ModelRetryEntry, ModelRetryState, ModelStepKey,
};
use crate::observation::transcript::{RuntimeClientTranscriptCursor, RuntimeClientTranscriptItem};
use crate::observation::{ObservationReadCut, TranscriptHeader};
use crate::presentation::{FactQuery, FactScope};

const TERMINALS: &[&str] = &[
    "attempt_completed",
    "attempt_cancelled",
    "attempt_timed_out",
    "attempt_limit_exceeded",
    "attempt_failed",
];

const STEP_FACTS: &[&str] = &[
    "model_request_started",
    "model_request_completed",
    "model_request_failed",
    "model_retry_scheduled",
];

pub(super) fn read<'a>(
    connection: &Connection,
    cut: &ObservationReadCut,
    rows: impl IntoIterator<Item = (&'a TranscriptHeader, u64)>,
    newest: bool,
) -> Result<Option<ModelRecoveryView>, ConversationStoreError> {
    let mut steps = BTreeSet::new();
    let mut drafts = Vec::new();
    if newest && let Some(step) = latest_step(connection, None, cut.read.journal)? {
        steps.insert(step);
    }
    for (header, sequence) in rows {
        if header.cursor <= cut.inherited_through {
            continue;
        }
        let terminal = header.reference_kind == "attempt_terminal";
        if !terminal && !is_assistant(header) {
            continue;
        }
        let Some(fact) = super::journal::find_event_at_sequence(connection, sequence)? else {
            continue;
        };
        if terminal {
            if let Some(attempt) = &fact.attempt_id
                && let Some(step) = latest_step(connection, Some(attempt), fact.sequence)?
            {
                steps.insert(step);
            }
            continue;
        }
        if let (
            RuntimeEvent::AssistantMessageCommitted {
                message_id,
                aborted,
            },
            Some(attempt),
            Some(turn),
        ) = (fact.event, fact.attempt_id, fact.turn_id)
        {
            let key = (attempt, turn);
            if aborted {
                drafts.push((header.cursor.into(), key.clone(), message_id));
            }
            steps.insert(key);
        }
    }
    project(connection, cut, steps, drafts)
}

fn is_assistant(header: &TranscriptHeader) -> bool {
    header
        .message
        .as_ref()
        .is_some_and(|header| header.role == "assistant")
        || header.display.as_ref().is_some_and(|entry| {
            matches!(
                entry.item,
                RuntimeClientTranscriptItem::Message {
                    message: rustx_types::message::types::MessageBlock::Assistant(_),
                }
            )
        })
}

fn latest_step(
    connection: &Connection,
    attempt: Option<&AttemptId>,
    through: u64,
) -> Result<Option<(AttemptId, TurnId)>, ConversationStoreError> {
    let result: Option<(String, String)> = if let Some(attempt) = attempt {
        connection.query_row_cached(concat!(
            "SELECT attempt_id,turn_id FROM entries INDEXED BY entries_journal_attempt_kind_idx
             WHERE conversation_id=rustx_conversation_row() AND attempt_key=",
            super::event_owner_key::attempt_parameter!("?1"),
            " AND wire_sequence<=?2 AND event_kind_key=x'0004' AND event_owner_kind='agent'
             ORDER BY wire_sequence DESC LIMIT 1"
        ), params![attempt.as_str(), through], |row| Ok((row.get(0)?, row.get(1)?))).optional()
    } else {
        connection.query_row_cached(
            "SELECT attempt_id,turn_id FROM entries INDEXED BY entries_journal_primary_request_kind_idx
             WHERE conversation_id=rustx_conversation_row() AND event_kind='model_request_started'
             AND event_owner_kind='agent' AND wire_sequence<=?1 ORDER BY wire_sequence DESC LIMIT 1",
            [through], |row| Ok((row.get(0)?, row.get(1)?))).optional()
    }.map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    Ok(result.map(|(attempt, turn)| (AttemptId::new(attempt), TurnId::new(turn))))
}

type DraftSeat = (
    RuntimeClientTranscriptCursor,
    (AttemptId, TurnId),
    MessageId,
);

fn project(
    connection: &Connection,
    cut: &ObservationReadCut,
    steps: BTreeSet<(AttemptId, TurnId)>,
    drafts: Vec<DraftSeat>,
) -> Result<Option<ModelRecoveryView>, ConversationStoreError> {
    let mut view = ModelRecoveryView::default();
    let mut terminals = BTreeMap::new();
    let mut by_step = BTreeMap::<_, Vec<_>>::new();
    for (cursor, step, message) in drafts {
        by_step.entry(step).or_default().push((cursor, message));
    }
    for (attempt, turn) in steps {
        let step = ModelStepKey {
            conversation_id: cut.read.conversation_id.clone(),
            attempt_id: attempt.clone(),
            step_id: turn.clone(),
        };
        let seats = by_step
            .remove(&(attempt.clone(), turn.clone()))
            .unwrap_or_default();
        let mut evidence = StepEvidence::default();
        for fact in facts(
            connection,
            cut,
            FactScope::Step(attempt.clone(), turn),
            STEP_FACTS,
            129,
        )? {
            evidence.fold(fact)?;
        }
        if evidence.retries.is_empty() && seats.is_empty() {
            continue;
        }
        let terminal = match terminals.entry(attempt.clone()) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => entry
                .insert(facts(connection, cut, FactScope::Attempt(attempt), TERMINALS, 1)?.pop()),
        };
        for (cursor, message) in seats {
            if let Some(request_id) = evidence.requests.remove(&message) {
                let superseded = evidence
                    .retries
                    .iter()
                    .any(|entry| entry.failed_request_id == request_id);
                view.drafts.push(AbortedAssistantDraft {
                    cursor,
                    step: step.clone(),
                    request_id,
                    provenance: draft_provenance(superseded, terminal.as_ref()),
                });
            }
        }
        if !evidence.retries.is_empty() {
            if terminal.is_some() {
                for retry in &mut evidence.retries {
                    retry.state = ModelRetryState::Closed;
                }
            }
            view.chains.push(ModelRetryChain {
                step,
                entries: evidence.retries,
            });
        }
    }
    view.drafts.sort_by_key(|draft| draft.cursor);
    Ok((!view.drafts.is_empty() || !view.chains.is_empty()).then_some(view))
}

fn facts(
    connection: &Connection,
    cut: &ObservationReadCut,
    scope: FactScope,
    kinds: &[&'static str],
    limit: usize,
) -> Result<Vec<RuntimeEventEnvelope>, ConversationStoreError> {
    super::journal::read_presentation_at(
        connection,
        &cut.read.conversation_id,
        &FactQuery {
            scope,
            kinds: kinds.to_vec(),
            before: None,
            after: 0,
            ascending: limit != 1,
            through: cut.read.journal,
            limit,
        },
    )
}

#[derive(Default)]
struct StepEvidence {
    requests: BTreeMap<MessageId, RequestId>,
    failures: BTreeMap<RequestId, (RequestIdentity, rustx_types::model::error::ModelError)>,
    retries: Vec<ModelRetryEntry>,
    pending: BTreeMap<RequestId, usize>,
}

impl StepEvidence {
    fn fold(&mut self, fact: RuntimeEventEnvelope) -> Result<(), ConversationStoreError> {
        match fact.event {
            RuntimeEvent::ModelRequestStarted {
                owner: ModelRequestOwner::Agent { identity },
                request_id,
                ..
            } => {
                self.requests
                    .insert(identity.provisional_message_id(), request_id.clone());
                if let Some(&index) = self.pending.get(&request_id) {
                    let retry = &mut self.retries[index];
                    retry.started_request_id = Some(request_id);
                    retry.state = ModelRetryState::Started;
                }
            }
            RuntimeEvent::ModelRequestCompleted { request_id, .. } => {
                self.close_request(&request_id);
            }
            RuntimeEvent::ModelRequestFailed {
                owner: ModelRequestOwner::Agent { identity },
                request_id,
                error,
                ..
            } => {
                self.close_request(&request_id);
                self.failures.insert(request_id, (identity, error));
            }
            RuntimeEvent::ModelRetryScheduled {
                failed_request_id,
                retry_number,
                retry_delay_ms,
                recovery,
                retry_index,
                retry_max,
            } => {
                let (mut identity, failure) = self
                    .failures
                    .remove(&failed_request_id)
                    .ok_or_else(|| storage("model retry failed request missing at Journal cut"))?;
                identity.retry_number = retry_number;
                self.pending
                    .insert(identity.request_id(), self.retries.len());
                self.retries.push(ModelRetryEntry {
                    failed_request_id,
                    failure_kind: failure.kind,
                    failure_message: failure.message.chars().take(256).collect(),
                    scheduled_at: fact.timestamp,
                    scheduled_sequence: fact.sequence,
                    retry_delay_ms,
                    recovery,
                    retry_index,
                    retry_max,
                    state: ModelRetryState::Scheduled,
                    started_request_id: None,
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn close_request(&mut self, request_id: &RequestId) {
        if let Some(index) = self.pending.remove(request_id) {
            self.retries[index].state = ModelRetryState::Closed;
        }
    }
}

fn draft_provenance(
    superseded: bool,
    terminal: Option<&RuntimeEventEnvelope>,
) -> Option<AbortedDraftProvenance> {
    use AbortedDraftProvenance as Provenance;
    if superseded {
        return Some(Provenance::Superseded);
    }
    Some(match &terminal?.event {
        RuntimeEvent::AttemptCancelled {
            reason: CancellationReason::UserRequested,
            ..
        } => Provenance::UserCancelled,
        RuntimeEvent::AttemptCancelled {
            reason: CancellationReason::RuntimeShutdown,
            ..
        }
        | RuntimeEvent::AttemptFailed {
            error:
                AttemptFailure::Runtime {
                    error: RuntimeError::RestartInterrupted { .. },
                },
            ..
        } => Provenance::Interrupted,
        RuntimeEvent::AttemptCancelled { .. } => Provenance::Cancelled,
        _ => Provenance::Failed,
    })
}

use std::collections::BTreeMap;

use rustx_events::types::{AttemptFailure, RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{AttemptId, MessageId, RequestId, TurnId};
use rustx_model::snapshot::{ModelRequestOwner, RequestIdentity};
use rustx_transcript::runtime::types::{CancellationReason, RuntimeError};

use super::statements::FixedStatements;
use super::{Connection, OptionalExtension, StoreError, storage};
use crate::observation::ObservationReadCut;
use crate::observation::model_recovery::{
    AbortedAssistantDraft, AbortedDraftProvenance, ModelRecoveryView, ModelRetryChain,
    ModelRetryEntry, ModelRetryState, ModelStepKey,
};
use crate::observation::transcript::ViewTranscriptCursor;

#[derive(Default)]
pub(super) struct Page {
    pub newest: bool,
    visible: BTreeMap<u64, ViewTranscriptCursor>,
}

impl Page {
    pub fn anchor(&mut self, sequence: u64, cursor: ViewTranscriptCursor) {
        self.visible.insert(sequence, cursor);
    }

    pub fn load<'a>(
        &self,
        connection: &Connection,
        owners: impl IntoIterator<Item = &'a str>,
        cut: &ObservationReadCut,
        statistics: Option<&mut super::observation_statistics::MountedStatistics>,
    ) -> Result<(super::observation_members::Attempts, Recovery), StoreError> {
        let latest = if self.newest {
            latest_step(connection, cut.read.journal)?
        } else {
            None
        };
        let mut recovery = Recovery::default();
        let mut keys = owners
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>();
        if let Some((attempt, _)) = &latest {
            keys.insert(attempt.as_str());
        }
        let states = super::observation_members::page(
            connection,
            &keys,
            cut.read.journal,
            statistics,
            |fact| {
                let cursor = self.visible.get(&fact.sequence).copied();
                if super::observation_members::owner(fact).is_some()
                    && !matches!(fact.event, RuntimeEvent::AssistantMessageCommitted { .. })
                {
                    recovery.close(fact, cursor);
                    Ok(())
                } else {
                    recovery.push(fact, cursor)
                }
            },
        )?;
        recovery.latest = latest;
        Ok((states, recovery))
    }
}

fn latest_step(connection: &Connection, through: u64) -> Result<Option<Step>, StoreError> {
    connection
        .query_row_cached(
            "SELECT CASE WHEN e.attempt_id IS NOT NULL THEN e.attempt_id WHEN e.attempt_num IS NOT NULL THEN coalesce(e.wire_conversation_id,rustx_conversation()) || '-attempt-' || e.attempt_num END, coalesce(e.turn_id,CAST(e.turn_num AS TEXT))
             FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire
               ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence
             WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=3 AND r.ref_key=''
               AND r.kind_code=3 AND r.wire_sequence<=?1 ORDER BY r.wire_sequence DESC LIMIT 1",
            [through],
            |row| {
                let attempt: String = row.get(0)?;
                let turn: String = row.get(1)?;
                Ok((AttemptId::new(attempt), TurnId::new(turn)))
            },
        )
        .optional()
        .map_err(|error| super::sqlite_error(&error, error.to_string()))
}

type Step = (AttemptId, TurnId);

/// The newest request remains visible even without a transcript row. Every
/// older chain needs a visible assistant row or the attempt's terminal row.
#[derive(Default)]
pub(super) struct Recovery {
    latest: Option<Step>,
    steps: BTreeMap<Step, StepEvidence>,
}

impl Recovery {
    pub(super) fn latest(&self) -> Option<&Step> {
        self.latest.as_ref()
    }

    pub(super) fn close(
        &mut self,
        fact: &RuntimeEventEnvelope,
        cursor: Option<ViewTranscriptCursor>,
    ) {
        let Some(attempt) = &fact.attempt_id else {
            return;
        };
        let reason = terminal_provenance(fact);
        for (key, evidence) in &mut self.steps {
            if key.0 == *attempt {
                evidence.close(reason);
                if self.latest.as_ref() == Some(key)
                    && let Some(cursor) = cursor
                {
                    evidence.anchor(cursor);
                }
            }
        }
    }

    pub(super) fn push(
        &mut self,
        fact: &RuntimeEventEnvelope,
        cursor: Option<ViewTranscriptCursor>,
    ) -> Result<(), StoreError> {
        let Some(attempt) = &fact.attempt_id else {
            return Ok(());
        };
        let Some(turn) = &fact.turn_id else {
            return Ok(());
        };
        match &fact.event {
            RuntimeEvent::ModelRequestStarted {
                owner: ModelRequestOwner::Agent { .. },
                ..
            } => {
                let key = (attempt.clone(), turn.clone());
                self.latest = Some(key.clone());
                self.steps.entry(key).or_default().fold(fact)?;
            }
            RuntimeEvent::ModelRequestCompleted { .. }
            | RuntimeEvent::ModelRequestFailed { .. }
            | RuntimeEvent::ModelRetryScheduled { .. }
            | RuntimeEvent::AssistantMessageCommitted { .. } => {
                if let Some(step) = self.steps.get_mut(&(attempt.clone(), turn.clone())) {
                    if let (
                        RuntimeEvent::AssistantMessageCommitted {
                            message_id,
                            aborted,
                        },
                        Some(cursor),
                    ) = (&fact.event, cursor)
                    {
                        step.assistant(cursor, message_id.clone(), *aborted);
                    } else {
                        step.fold(fact)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn view(
        &mut self,
        cut: &ObservationReadCut,
        first: u64,
    ) -> Option<ModelRecoveryView> {
        let mut view = ModelRecoveryView::default();
        self.steps.retain(|key, evidence| {
            evidence.drafts.retain(|(cursor, _)| cursor.get() >= first);
            self.latest.as_ref() == Some(key)
                || (!evidence.retries.is_empty()
                    && evidence
                        .last_row
                        .is_some_and(|cursor| cursor.get() >= first))
                || !evidence.drafts.is_empty()
        });
        for ((attempt, turn), evidence) in &self.steps {
            if evidence.retries.is_empty() && evidence.drafts.is_empty() {
                continue;
            }
            let step = ModelStepKey {
                conversation_id: cut.read.conversation_id.clone(),
                attempt_id: attempt.clone(),
                step_id: turn.clone(),
            };
            for (cursor, message) in &evidence.drafts {
                if let Some(request_id) = evidence.requests.get(message) {
                    let superseded = evidence
                        .retries
                        .iter()
                        .any(|entry| &entry.failed_request_id == request_id);
                    view.drafts.push(AbortedAssistantDraft {
                        cursor: *cursor,
                        step: step.clone(),
                        request_id: request_id.clone(),
                        provenance: if superseded {
                            Some(AbortedDraftProvenance::Superseded)
                        } else {
                            evidence.terminal
                        },
                    });
                }
            }
            if !evidence.retries.is_empty() {
                view.chains.push(ModelRetryChain {
                    step,
                    entries: evidence.retries.clone(),
                });
            }
        }
        view.drafts.sort_by_key(|draft| draft.cursor);
        (!view.drafts.is_empty() || !view.chains.is_empty()).then_some(view)
    }
}

#[derive(Default)]
struct StepEvidence {
    last_row: Option<ViewTranscriptCursor>,
    drafts: Vec<(ViewTranscriptCursor, MessageId)>,
    terminal: Option<AbortedDraftProvenance>,
    requests: BTreeMap<MessageId, RequestId>,
    failures: BTreeMap<RequestId, (RequestIdentity, rustx_model::error::ModelErrorKind, String)>,
    retries: Vec<ModelRetryEntry>,
    pending: BTreeMap<RequestId, usize>,
}

impl StepEvidence {
    fn assistant(&mut self, cursor: ViewTranscriptCursor, message: MessageId, aborted: bool) {
        self.anchor(cursor);
        if aborted {
            self.drafts.push((cursor, message));
        }
    }

    fn anchor(&mut self, cursor: ViewTranscriptCursor) {
        self.last_row = Some(
            self.last_row
                .map_or(cursor, |previous| previous.max(cursor)),
        );
    }

    fn close(&mut self, reason: AbortedDraftProvenance) {
        self.terminal = Some(reason);
        self.pending.clear();
        self.failures.clear();
        for retry in &mut self.retries {
            retry.state = ModelRetryState::Closed;
        }
    }

    fn fold(&mut self, fact: &RuntimeEventEnvelope) -> Result<(), StoreError> {
        match &fact.event {
            RuntimeEvent::ModelRequestStarted {
                owner: ModelRequestOwner::Agent { identity },
                request_id,
                ..
            } => {
                self.requests
                    .insert(identity.provisional_message_id(), request_id.clone());
                if let Some(&index) = self.pending.get(request_id) {
                    let retry = &mut self.retries[index];
                    retry.started_request_id = Some(request_id.clone());
                    retry.state = ModelRetryState::Started;
                }
            }
            RuntimeEvent::ModelRequestCompleted { request_id, .. } => {
                self.close_request(request_id);
            }
            RuntimeEvent::ModelRequestFailed {
                owner: ModelRequestOwner::Agent { identity },
                request_id,
                error,
                ..
            } => {
                self.close_request(request_id);
                self.failures.insert(
                    request_id.clone(),
                    (
                        identity.clone(),
                        error.kind.clone(),
                        error.message.chars().take(256).collect(),
                    ),
                );
            }
            RuntimeEvent::ModelRetryScheduled {
                failed_request_id,
                retry_number,
                retry_delay_ms,
                recovery,
                retry_index,
                retry_max,
            } => {
                let (mut identity, failure_kind, failure_message) = self
                    .failures
                    .remove(failed_request_id)
                    .ok_or_else(|| storage("model retry failed request missing at Journal cut"))?;
                identity.retry_number = *retry_number;
                self.pending
                    .insert(identity.request_id(), self.retries.len());
                self.retries.push(ModelRetryEntry {
                    failed_request_id: failed_request_id.clone(),
                    failure_kind,
                    failure_message,
                    scheduled_at: fact.timestamp,
                    scheduled_sequence: fact.sequence,
                    retry_delay_ms: *retry_delay_ms,
                    recovery: *recovery,
                    retry_index: *retry_index,
                    retry_max: *retry_max,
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

fn terminal_provenance(terminal: &RuntimeEventEnvelope) -> AbortedDraftProvenance {
    use AbortedDraftProvenance as Provenance;
    match &terminal.event {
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
    }
}

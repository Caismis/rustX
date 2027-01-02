use super::{Session, decode, encode, journal, storage};
use crate::records::tasks;
use crate::wait::{AgentAnswer, DeliveryState};
use crate::wait::{
    ApprovalWait, AuditReceipt, Observation, ObservationClaim, ObservationClaims, ObservationWait,
    PendingAgentReport, QuestionnaireReceipt, WaitOwner,
};
use chrono::{TimeDelta, Utc};
use rusqlite::{Connection, OptionalExtension as _};
use rustx_events::interaction::InteractionSubject;
use rustx_events::runtime::interaction::{
    interaction_requested_event_id, interaction_settled_event_id,
};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::SubagentId;
use rustx_identity::{AttemptId, ConversationId, InteractionId};
use rustx_transcript::tools::types::{ToolInvocationId, ToolOrigin};
use serde::{Deserialize, Serialize};
use {
    crate::{StoreError as Error, process_death},
    rustx_transcript::durable::canonical::TranscriptCursor,
};

const KIND: &str = "native_wait";
const CLAIMS: &str = "agent_observation_claims";

#[derive(Deserialize, Serialize)]
struct Question {
    id: InteractionId,
    cursor: TranscriptCursor,
    #[serde(skip_serializing_if = "Option::is_none")]
    approval: Option<ApprovalWait>,
}

fn mismatch() -> Error {
    Error::InvalidReference("native wait does not match its original invocation".into())
}

fn key(owner: &WaitOwner) -> Result<String, Error> {
    match (&owner.invocation, &owner.direct) {
        (ToolInvocationId::Programmatic { attempt_id, .. }, None)
            if attempt_id == &owner.attempt =>
        {
            encode(&(attempt_id, &owner.invocation), KIND)
        }
        (ToolInvocationId::Agent { .. }, Some(occurrence)) => {
            encode(&(&owner.attempt, &owner.invocation, occurrence), KIND)
        }
        _ => Err(mismatch()),
    }
}

pub(super) fn pending_wait(
    conn: &Connection,
    attempt: &AttemptId,
    id: &ToolInvocationId,
) -> Result<bool, Error> {
    let key = encode(&(attempt, id), KIND)?;
    // A child may park during approval or inside the tool. Approval settlement
    // removes its task in the same transaction as the audit event.
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM tasks WHERE conversation_id=rustx_conversation_row()
         AND kind=?2 AND task_key IN (?1, 'approval:' || ?1) AND status='waiting')",
        [key.as_str(), KIND],
        |row| row.get(0),
    )
    .map_err(|e| crate::records::sql_error("verify wait dependency", &e))
}

fn claims(conn: &Connection, id: &ConversationId) -> Result<ObservationClaims, Error> {
    tasks::read_task(conn, id, CLAIMS, "")?.map_or_else(
        || Ok(ObservationClaims::default()),
        |task| decode(&task.record, CLAIMS),
    )
}

fn delegation_key(
    origin: &rustx_events::runtime::subagent::AgentActivationOrigin,
) -> Result<Option<String>, Error> {
    let Some(route) = origin.delivery() else {
        return Ok(None);
    };
    key(&WaitOwner {
        attempt: route.attempt.clone(),
        invocation: origin.invocation_id().ok_or_else(mismatch)?.clone(),
        direct: route.direct.clone(),
    })
    .map(Some)
}

pub(super) fn admit_delegation(
    tx: &Connection,
    id: &ConversationId,
    event: &RuntimeEvent,
) -> Result<(), Error> {
    let RuntimeEvent::SubagentOwnershipCommitted {
        origin,
        subagent_id,
        ..
    } = event
    else {
        return Ok(());
    };
    let Some(key) = delegation_key(origin)? else {
        return Ok(());
    };
    let waiting = origin
        .delivery()
        .is_some_and(|d| d.mode != rustx_events::runtime::subagent::ReportMode::Inbox);
    let timeout_seconds = rustx_execution_protocol::Seconds::from_secs(30);
    let deadline =
        Utc::now() + TimeDelta::from_std(timeout_seconds.duration()).map_err(|_| mismatch())?;
    let wait = ObservationWait {
        subject: Observation::Delegation {
            activation: subagent_id.clone(),
            delivery: if waiting {
                DeliveryState::Waiting
            } else {
                DeliveryState::Dispatched
            },
        },
        timeout_seconds,
        deadline,
        result: None,
    };
    tasks::create_task(
        tx,
        id,
        KIND,
        &key,
        if waiting {
            tasks::WAITING
        } else {
            tasks::TERMINAL
        },
        waiting.then(|| tasks::instant(deadline)).as_deref(),
        &wait,
    )
}

fn finish_delegation(
    tx: &Connection,
    id: &ConversationId,
    key: &str,
    reason: DeliveryState,
) -> Result<(), Error> {
    let task = tasks::read_task(tx, id, KIND, key)?.ok_or_else(mismatch)?;
    let mut wait: ObservationWait = decode(&task.record, KIND)?;
    let Observation::Delegation {
        delivery,
        activation,
    } = &mut wait.subject
    else {
        return Err(mismatch());
    };
    if *delivery != DeliveryState::Waiting {
        return Ok(());
    }
    *delivery = if wait.deadline <= Utc::now() {
        DeliveryState::Expired
    } else {
        reason
    };
    if *delivery == DeliveryState::Collected
        && !super::inbox::mark_producer_delivery_done(
            tx,
            &crate::subagent_facts::terminal_correlation(activation),
        )?
    {
        return Err(mismatch());
    }
    tasks::put_task(tx, id, KIND, key, tasks::TERMINAL, None, &wait)
}

pub(super) fn collect_delegation(
    tx: &Connection,
    id: &ConversationId,
    event: &RuntimeEvent,
) -> Result<(), Error> {
    let RuntimeEvent::SubagentTerminalPublished { subagent_id, .. } = event else {
        return Err(mismatch());
    };
    let owner = journal::find_event_by_id(
        tx,
        &crate::subagent_facts::subagent_ownership_event_id(subagent_id),
    )?
    .ok_or_else(mismatch)?;
    let RuntimeEvent::SubagentOwnershipCommitted { origin, .. } = owner.event else {
        return Err(mismatch());
    };
    if let Some(key) = delegation_key(&origin)? {
        finish_delegation(tx, id, &key, DeliveryState::Collected)?;
    }
    Ok(())
}

impl Session {
    pub fn detach_delegation(&self, owner: &WaitOwner, reason: DeliveryState) -> Result<(), Error> {
        if !matches!(reason, DeliveryState::UserInput | DeliveryState::Expired) {
            return Err(mismatch());
        }
        let key = key(owner)?;
        let id = self.conversation_id.clone();
        self.write_batch(move |tx| finish_delegation(tx, &id, &key, reason))
    }

    pub fn agent_answer(&self, activation: &SubagentId) -> Result<Option<AgentAnswer>, Error> {
        use rustx_transcript::message::types::UserContentBlock::{RuntimeArchive, Text};
        self.read_transaction(|tx| {
            let Some(event) = journal::find_event_by_id(
                tx,
                &crate::subagent_facts::terminal_event_id(activation),
            )?
            else {
                return Ok(None);
            };
            let RuntimeEvent::SubagentTerminalPublished {
                report, message_id, ..
            } = event.event
            else {
                return Err(mismatch());
            };
            let collected: Option<String> = tx
                .query_row(
                    "SELECT record FROM submissions WHERE conversation_id=rustx_conversation_row()
                 AND channel='inbound' AND status='done' AND correlation=?1",
                    [crate::subagent_facts::terminal_correlation(activation)],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| crate::records::sql_error("read inline activation answer", &e))?;
            let message = match collected {
                Some(row) => decode(&row, "inline agent report")?,
                None => journal::load_user_notification_tx(tx, &message_id, "agent")?,
            };
            if message.id != message_id {
                return Err(mismatch());
            }
            let [Text(text), rest @ ..] = message.content.as_slice() else {
                return Err(mismatch());
            };
            let archive = match rest {
                [] => None,
                [RuntimeArchive(guidance)] => Some(guidance.text.clone()),
                _ => return Err(mismatch()),
            };
            Ok(Some(AgentAnswer {
                text: text.text.clone(),
                report,
                archive,
            }))
        })
    }

    pub fn pending_agent_report(
        &self,
        activation: &rustx_identity::SubagentId,
    ) -> Result<Option<PendingAgentReport>, Error> {
        use rustx_transcript::message::types::UserContentBlock::{RuntimeArchive, Text};
        let id = crate::subagent_facts::terminal_message_id(activation);
        self.read_transaction(|tx| {
            let Some(message) = super::inbox::pending_message(tx, id.as_str())? else {
                return Ok(None);
            };
            match message.content.as_slice() {
                [Text(text)] => Ok(Some(PendingAgentReport::Inline(text.text.clone()))),
                [Text(_), RuntimeArchive(guidance)] => Ok(Some(PendingAgentReport::Archived {
                    runtime_archive: guidance.text.clone(),
                })),
                _ => Err(mismatch()),
            }
        })
    }

    pub fn published_job(
        &self,
        job: rustx_identity::JobId,
        agent: &rustx_identity::AgentId,
    ) -> Result<Option<rustx_transcript::tools::background::JobOutput>, Error> {
        use rustx_events::types::BackgroundTerminalState;
        use rustx_identity::EventId;
        use rustx_transcript::tools::background::{JobOutput, JobSnapshot, JobStatus};
        self.read_transaction(|tx| {
            let Some(id) = super::jobs::execution_of(tx, job)? else {
                return super::jobs::published_child(tx, job);
            };
            let id = &id;
            if let Some(task) =
                tasks::read_task(tx, &self.conversation_id, "job_output", id.as_str())?
            {
                let output: JobOutput = decode(&task.record, "job output")?;
                if output.job.id != job || output.job.owner_agent_id != *agent {
                    return Err(mismatch());
                }
                return Ok(Some(output));
            }
            let event = EventId::new(format!("background-terminal-event:{id}"));
            let Some(terminal) = journal::find_event_by_id(tx, &event)? else {
                return Ok(None);
            };
            let RuntimeEvent::BackgroundTerminalPublished {
                execution_id,
                state: BackgroundTerminalState::OutcomeUnknown,
                ..
            } = terminal.event
            else {
                return Err(storage("terminal Job has no published snapshot"));
            };
            let event = EventId::new(format!("background-committed-event:{id}"));
            let owned = journal::find_event_by_id(tx, &event)?.ok_or_else(mismatch)?;
            let RuntimeEvent::BackgroundExecutionCommitted {
                execution_id: committed,
                job_id,
                tool_name,
                ..
            } = owned.event
            else {
                return Err(mismatch());
            };
            if execution_id != *id || committed != *id || job_id != job {
                return Err(mismatch());
            }
            let detail =
                "Job interrupted by restart. Its outcome is unknown and it was not restarted."
                    .to_owned();
            Ok(Some(JobOutput {
                job: JobSnapshot {
                    id: job,
                    owner_agent_id: agent.clone(),
                    label: tool_name.clone(),
                    kind: tool_name,
                    status: JobStatus::OutcomeUnknown,
                    started_at: None,
                    finished_at: Some(terminal.timestamp),
                    exit_code: None,
                    signal: None,
                    full_output_path: None,
                    detail: Some(detail.clone()),
                },
                output: String::new(),
                full_output_path: None,
                full_output_error: Some(detail),
                truncated: true,
                timed_out: false,
            }))
        })
    }

    pub fn has_native_wait(&self, owner: &WaitOwner) -> Result<bool, Error> {
        let key = key(owner)?;
        self.read_transaction(|tx| {
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM tasks WHERE conversation_id=rustx_conversation_row()
                 AND kind=?2 AND task_key=?1)",
                [key.as_str(), KIND],
                |row| row.get(0),
            )
            .map_err(|e| crate::records::sql_error("find native wait", &e))
        })
    }

    pub fn questionnaire(&self, owner: &WaitOwner) -> Result<Option<QuestionnaireReceipt>, Error> {
        let key = key(owner)?;
        self.read_transaction(|tx| {
            let Some(task) = tasks::read_task(tx, &self.conversation_id, KIND, &key)? else {
                return Ok(None);
            };
            let Question { id, cursor, .. } = decode(&task.record, KIND)?;
            let request = journal::find_event_by_id(tx, &interaction_requested_event_id(&id))?
                .ok_or_else(mismatch)?;
            let settlement = if task.status == tasks::TERMINAL {
                let event = journal::find_event_by_id(tx, &interaction_settled_event_id(&id))?
                    .ok_or_else(mismatch)?;
                let RuntimeEvent::InteractionSettled { settlement, .. } = event.event else {
                    return Err(mismatch());
                };
                Some(settlement)
            } else {
                None
            };
            Ok(Some(QuestionnaireReceipt {
                requested: (request, cursor),
                settlement,
            }))
        })
    }

    pub fn pending_approval(&self, owner: &WaitOwner) -> Result<Option<ApprovalWait>, Error> {
        let key = format!("approval:{}", key(owner)?);
        self.read_transaction(|tx| {
            let Some(task) = tasks::read_task(tx, &self.conversation_id, KIND, &key)? else {
                return Ok(None);
            };
            if task.status != tasks::WAITING {
                return Ok(None);
            }
            let question: Question = decode(&task.record, KIND)?;
            let wait = question.approval.ok_or_else(mismatch)?;
            if question.id != wait.id
                || owner.invocation != wait.intent.tool.invocation.id
                || journal::terminal_sequence(tx, &format!("interaction:{}", wait.id))?.is_some()
            {
                return Err(mismatch());
            }
            Ok(Some(wait))
        })
    }

    pub fn commit_native_interaction(
        &self,
        owner: &WaitOwner,
        approval: Option<ApprovalWait>,
        event: RuntimeEventEnvelope,
    ) -> Result<AuditReceipt, Error> {
        // An invocation can ask for approval and then park in its body.
        let key = if approval.is_some() {
            format!("approval:{}", key(owner)?)
        } else {
            key(owner)?
        };
        if event.attempt_id.as_ref() != Some(&owner.attempt) {
            return Err(mismatch());
        }
        let opening = match &event.event {
            RuntimeEvent::InteractionRequested {
                interaction_id,
                subject:
                    InteractionSubject::Questionnaire {
                        invocation_id,
                        requester,
                        ..
                    },
            } if approval.is_none()
                && invocation_id == &owner.invocation
                && requester.origin == ToolOrigin::Builtin
                && requester.tool_name == "ask_user_question" =>
            {
                Some(interaction_id.clone())
            }
            RuntimeEvent::InteractionRequested {
                interaction_id,
                subject:
                    InteractionSubject::Approval {
                        invocation_id,
                        tool_id,
                        tool_name,
                        ..
                    },
            } if invocation_id == &owner.invocation
                && approval.as_ref().is_some_and(|wait| {
                    wait.id == *interaction_id
                        && wait.intent.tool.invocation.id == owner.invocation
                        && wait.intent.tool.invocation.tool_id == *tool_id
                        && wait.intent.tool.invocation.tool_name == *tool_name
                }) =>
            {
                Some(interaction_id.clone())
            }
            RuntimeEvent::InteractionSettled { .. } => None,
            _ => return Err(mismatch()),
        };
        let store = self.clone();
        let (audit, cursor) = self.write_batch(move |tx| {
            let conversation = &store.conversation_id;
            let persisted = journal::persist_event_tx(&store.conn, tx, conversation, event)?;
            let cursor = persisted.transcript_cursor.ok_or_else(mismatch)?;
            if let Some(id) = opening {
                tasks::create_task(
                    tx,
                    conversation,
                    KIND,
                    &key,
                    tasks::WAITING,
                    None,
                    &Question {
                        id,
                        cursor,
                        approval,
                    },
                )?;
            } else {
                let task = tasks::read_task(tx, conversation, KIND, &key)?.ok_or_else(mismatch)?;
                let question: Question = decode(&task.record, KIND)?;
                if task.status != tasks::WAITING
                    || question.approval != approval
                    || persisted.event.event_id != interaction_settled_event_id(&question.id)
                {
                    return Err(mismatch());
                }
                if approval.is_some() {
                    // A settled approval is history, never replay authority.
                    tasks::delete_task(tx, conversation, KIND, &key)?;
                } else {
                    tasks::put_task(
                        tx,
                        conversation,
                        KIND,
                        &key,
                        tasks::TERMINAL,
                        None,
                        &question,
                    )?;
                }
            }
            process_death::reach_event("before:interaction", &persisted.event.event);
            Ok((persisted.event, cursor))
        })?;
        process_death::reach_event("after:interaction", &audit.event);
        Ok((audit, cursor))
    }

    pub fn observation_wait(&self, owner: &WaitOwner) -> Result<Option<ObservationWait>, Error> {
        let key = key(owner)?;
        self.read_transaction(|tx| {
            tasks::read_task(tx, &self.conversation_id, KIND, &key)?
                .map(|task| decode(&task.record, KIND))
                .transpose()
        })
    }

    pub fn register_observation(
        &self,
        owner: &WaitOwner,
        mut subject: Observation,
        timeout: std::time::Duration,
    ) -> Result<ObservationWait, Error> {
        let key = key(owner)?;
        let id = self.conversation_id.clone();
        let deadline = TimeDelta::from_std(timeout)
            .ok()
            .and_then(|duration| Utc::now().checked_add_signed(duration))
            .ok_or_else(|| storage("observation deadline out of range"))?;
        self.write_batch(move |tx| {
            if let Observation::Agent { start, .. } = &mut subject {
                let latest = claims(tx, &id)?;
                start.message = start.message.max(latest.message);
                start.human_input = start.human_input.max(latest.human_input);
            }
            let wait = ObservationWait {
                subject,
                timeout_seconds: rustx_execution_protocol::Seconds::from_millis(
                    u64::try_from(timeout.as_millis()).expect("checked chrono duration"),
                ),
                deadline,
                result: None,
            };
            tasks::create_task(
                tx,
                &id,
                KIND,
                &key,
                tasks::WAITING,
                Some(&tasks::instant(deadline)),
                &wait,
            )?;
            Ok(wait)
        })
    }

    pub fn observation_claims(&self) -> Result<ObservationClaims, Error> {
        self.read_transaction(|tx| claims(tx, &self.conversation_id))
    }

    /// Keep observing on `None`. Another wait or request already consumed the input.
    pub fn settle_observation(
        &self,
        owner: &WaitOwner,
        result: &rustx_transcript::tools::types::ToolExecutionResult,
        claim: Option<ObservationClaim>,
    ) -> Result<Option<crate::PendingMutationOutcome>, Error> {
        let key = key(owner)?;
        let id = self.conversation_id.clone();
        let result = result.clone();
        self.write_batch(move |tx| {
            let task = tasks::read_task(tx, &id, KIND, &key)?.ok_or_else(mismatch)?;
            let mut wait: ObservationWait = decode(&task.record, KIND)?;
            if task.status != tasks::WAITING || wait.result.is_some() {
                return Err(mismatch());
            }
            let mut consumed = false;
            if let Some(ObservationClaim::Job) = claim {
                let Observation::Job { id } = &wait.subject else {
                    return Err(mismatch());
                };
                consumed = super::jobs::mark_job_delivery_done(tx, *id)?;
            } else if let Some(ObservationClaim::Agent(activation)) = claim {
                let Observation::Agent {
                    target,
                    activations,
                    ..
                } = &wait.subject
                else {
                    return Err(mismatch());
                };
                if target.is_some() && !activations.contains(&activation) {
                    return Err(mismatch());
                }
                let correlation = crate::subagent_facts::terminal_correlation(&activation);
                if !super::inbox::mark_producer_delivery_done(tx, &correlation)? {
                    return Ok(None);
                }
                consumed = true;
            } else if let Some(claim) = claim {
                let Observation::Agent { start, target, .. } = &wait.subject else {
                    return Err(mismatch());
                };
                let mut current = claims(tx, &id)?;
                let (watermark, initial, sequence) = match claim {
                    ObservationClaim::Message(sequence) if target.is_none() => {
                        (&mut current.message, start.message, sequence)
                    }
                    ObservationClaim::HumanInput(sequence) => {
                        (&mut current.human_input, start.human_input, sequence)
                    }
                    _ => return Err(mismatch()),
                };
                if sequence <= (*watermark).max(initial) {
                    return Ok(None);
                }
                *watermark = sequence;
                tasks::put_task(tx, &id, CLAIMS, "", tasks::TERMINAL, None, &current)?;
            }
            wait.result = Some(Box::new(result));
            tasks::put_task(tx, &id, KIND, &key, tasks::TERMINAL, None, &wait)?;
            Ok(Some(if consumed {
                let read_cut = super::reading::cut(tx, &id)?;
                crate::PendingMutationOutcome::Applied {
                    pending_observation: super::observation_receipt::pending(
                        tx, &read_cut, None, None, None,
                    ),
                    read_cut,
                }
            } else {
                crate::PendingMutationOutcome::NotPending
            }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite::test_support::{store, success_result};
    use rustx_identity::MessageId;
    use rustx_transcript::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};

    #[test]
    fn terminal_wait_removes_the_callback_once_even_after_publication_retry() {
        use crate::sqlite::test_support::{own_normal_subagent, success_publication};
        use rustx_identity::{AgentId, SubagentId};
        let store = store();
        store.observe_commits();
        let child = AgentId::new("child");
        let activation = SubagentId::for_conversation(&store.conversation_id, 1);
        own_normal_subagent(&store, &activation, &child);
        let publish = || {
            let (report, event) = success_publication(&store, &activation, &child, "report");
            store.accept_subagent_terminal(report, event).unwrap().0
        };
        let owner = |child_sequence| {
            let wait = programmatic_wait(child_sequence);
            store
                .register_observation(
                    &wait,
                    Observation::Agent {
                        target: Some(child.clone()),
                        activations: vec![activation.clone()],
                        start: ObservationClaims::default(),
                    },
                    std::time::Duration::from_secs(30),
                )
                .unwrap();
            wait
        };
        let first = owner(1);
        let racing = owner(2);
        let accepted = publish();
        assert_eq!(
            store.pending_agent_report(&activation).unwrap(),
            Some(PendingAgentReport::Inline("report".into()))
        );
        let claim = || Some(ObservationClaim::Agent(activation.clone()));
        let result = success_result("report");
        let receipt = store.settle_observation(&first, &result, claim()).unwrap();
        assert!(
            matches!(receipt, Some(crate::PendingMutationOutcome::Applied { pending_observation: Some(receipt), .. }) if receipt.total == 0)
        );
        assert!(
            store
                .settle_observation(&racing, &result, claim())
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .observation_wait(&racing)
                .unwrap()
                .unwrap()
                .result
                .is_none()
        );
        let retry = publish();
        assert!(retry.retried);
        assert_eq!(accepted.sequence, retry.sequence);
        assert_eq!(store.load_pending().unwrap(), []);
        assert!(store.pending_agent_report(&activation).unwrap().is_none());
        assert_eq!(
            store
                .observation_wait(&first)
                .unwrap()
                .unwrap()
                .result
                .as_deref(),
            Some(&result)
        );
    }

    fn programmatic_wait(child_sequence: u32) -> WaitOwner {
        let attempt = AttemptId::new("attempt");
        WaitOwner {
            invocation: ToolInvocationId::Programmatic {
                attempt_id: attempt.clone(),
                parent: ToolCallOccurrenceRef::new(
                    MessageId::new("parent"),
                    ContentBlockIndex::new(0),
                ),
                child_sequence,
            },
            attempt,
            direct: None,
        }
    }

    #[test]
    fn a_claim_settles_only_its_winning_dependency_and_fences_a_late_park() {
        let store = store();
        let attempt = AttemptId::new("attempt");
        let first = programmatic_wait(1);
        let second = programmatic_wait(2);
        let pending = |wait: &WaitOwner| {
            store
                .read_transaction(|tx| pending_wait(tx, &attempt, &wait.invocation))
                .unwrap()
        };
        assert!(!pending(&first));
        let approval = format!("approval:{}", key(&first).unwrap());
        let id = store.conversation_id();
        tasks::create_task(
            &store.lock().unwrap(),
            id,
            KIND,
            &approval,
            tasks::WAITING,
            None,
            &(),
        )
        .unwrap();
        assert!(pending(&first));
        assert!(!pending(&second));
        tasks::delete_task(&store.lock().unwrap(), id, KIND, &approval).unwrap();
        assert!(!pending(&first));

        for wait in [&first, &second] {
            store
                .register_observation(
                    wait,
                    Observation::Agent {
                        target: None,
                        activations: Vec::new(),
                        start: ObservationClaims::default(),
                    },
                    std::time::Duration::from_secs(30),
                )
                .unwrap();
            assert!(pending(wait));
        }
        let result = success_result("human wake");
        let wake = Some(ObservationClaim::HumanInput(1));
        assert!(
            store
                .settle_observation(&first, &result, wake.clone())
                .unwrap()
                .is_some()
        );
        assert!(!pending(&first));
        assert_eq!(
            store
                .observation_wait(&first)
                .unwrap()
                .unwrap()
                .result
                .as_deref(),
            Some(&result)
        );
        assert!(store.settle_observation(&first, &result, None).is_err());
        assert!(
            store
                .settle_observation(&second, &result, wake)
                .unwrap()
                .is_none()
        );
        assert!(pending(&second));
        assert!(
            store
                .observation_wait(&second)
                .unwrap()
                .unwrap()
                .result
                .is_none()
        );
        assert!(
            store
                .settle_observation(
                    &second,
                    &success_result("agent wake"),
                    Some(ObservationClaim::Message(1))
                )
                .unwrap()
                .is_some()
        );
        assert_eq!(
            store.observation_claims().unwrap(),
            ObservationClaims {
                message: 1,
                human_input: 1
            }
        );
    }
}

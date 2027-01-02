use super::super::SubagentTerminalState as TerminalState;
use super::super::bound_utf8;
use super::super::ipc::{ChildResultStatus, ResultFrame};
use super::super::process::PhysicalOutcome;
use super::super::process::PhysicalSettlement;
use super::super::terminal_publication;
use super::super::terminal_settlement;
use super::super::workflow_output_event;
use super::NotificationState;
use super::SubagentLifecycle;
use super::SubagentRecord;
use super::SubagentRegistry;
use super::SubagentTerminalMode;
use super::TerminalCandidate;
use super::observation::publish_committed_snapshot;
use super::observation::publish_snapshot;
use crate::runtime::identity::SubagentId;
use rustx_events::runtime::subagent::ChildReport;
use rustx_events::types::SubagentOwnershipKind;
use rustx_transcript::runtime::types::CancellationReason;
use std::sync::Arc;
use std::sync::PoisonError;
use {
    super::super::{MAX_DIAGNOSTIC_BYTES, report},
    rustx_events::runtime::subagent::REPORT_INLINE_BYTES,
};

struct TerminalPublicationClaim {
    registry: SubagentRegistry,
    activation: SubagentId,
}

impl Drop for TerminalPublicationClaim {
    fn drop(&mut self) {
        self.registry
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .terminal_inflight
            .remove(&self.activation);
    }
}

fn validate_workflow_candidate(
    terminal: &SubagentTerminalMode,
    candidate: TerminalCandidate,
) -> TerminalCandidate {
    let SubagentTerminalMode::WorkflowOutput { output_schema, .. } = terminal else {
        return candidate;
    };
    if candidate.state != TerminalState::Succeeded {
        return candidate;
    }
    let Some(output_schema) = output_schema else {
        let workflow_value = candidate.content.clone().map(serde_json::Value::String);
        return TerminalCandidate {
            workflow_value,
            ..candidate
        };
    };
    let value = candidate
        .content
        .as_deref()
        .ok_or_else(|| "the Workflow Agent returned no terminal value".to_owned())
        .and_then(|content| {
            serde_json::from_str::<serde_json::Value>(content)
                .map_err(|error| format!("the Workflow Agent terminal value was not JSON: {error}"))
        })
        .and_then(|value| {
            let validator = jsonschema::Validator::new(output_schema)
                .map_err(|error| format!("the Workflow Agent output schema is invalid: {error}"))?;
            if validator.is_valid(&value) {
                Ok(value)
            } else {
                Err(
                    "the Workflow Agent terminal value violated its frozen output schema"
                        .to_owned(),
                )
            }
        });
    match value {
        Ok(value) => TerminalCandidate {
            workflow_value: Some(value),
            ..candidate
        },
        Err(diagnostic) => TerminalCandidate {
            physical_settlement_proven: false,
            state: TerminalState::Failed,
            content: None,
            report: None,
            workflow_value: None,
            diagnostic: Some(bound_utf8(diagnostic, MAX_DIAGNOSTIC_BYTES)),
            reason: None,
            ..candidate
        },
    }
}

fn validate_workflow_text_size(answer: &str) -> Result<(), String> {
    let bytes = serde_json::to_vec(&serde_json::json!({"text": answer}))
        .map_err(|error| error.to_string())?
        .len();
    if bytes > rustx_transcript::runtime::workflow::MAX_VALUE_BYTES {
        return Err(format!(
            "Workflow text result requires {bytes} bytes and exceeds its value budget"
        ));
    }
    Ok(())
}

/// Builds the bounded content blocks of a terminal publication.
fn terminal_blocks(
    conversation_id: &crate::runtime::identity::ConversationId,
    record: &SubagentRecord,
    candidate: &TerminalCandidate,
) -> Vec<rustx_transcript::message::types::UserContentBlock> {
    let subject = format!(
        "Agent {} activation {} (profile \"{}\")",
        record
            .task_name
            .as_ref()
            .expect("a normal terminal publication belongs to a named Agent"),
        record.subagent_id.activation_ref(conversation_id),
        record.agent,
    );
    let text = match candidate.state {
        TerminalState::Succeeded => candidate.content.clone().unwrap_or_default(),
        TerminalState::Failed | TerminalState::TimedOut | TerminalState::LimitExceeded => format!(
            "{subject} failed: {}.",
            candidate
                .diagnostic
                .clone()
                .unwrap_or_else(|| "unknown failure".to_owned()),
        ),
        TerminalState::Cancelled => format!(
            "{subject} was cancelled ({}).",
            candidate.reason.map_or("cancelled", reason_text),
        ),
        TerminalState::Interrupted => format!(
            "{subject} was interrupted: its actual outcome is unknown and it was not restarted."
        ),
    };
    vec![rustx_transcript::message::types::UserContentBlock::Text(
        rustx_transcript::message::content::TextBlock {
            text: if candidate.state == TerminalState::Succeeded {
                text
            } else {
                bound_utf8(text, MAX_DIAGNOSTIC_BYTES)
            },
        },
    )]
}

pub(super) fn abort_deadline_task(task: Option<tokio::task::JoinHandle<()>>) {
    if let Some(task) = task {
        task.abort();
    }
}

const fn reason_text(reason: CancellationReason) -> &'static str {
    match reason {
        CancellationReason::UserRequested => "requested by the user",
        CancellationReason::RuntimeShutdown => "the runtime is shutting down",
        CancellationReason::ParentCancelled => "the parent operation was cancelled",
        CancellationReason::SubagentExecutionDeadlineExceeded => {
            "the subagent execution deadline expired"
        }
    }
}

impl SubagentRegistry {
    async fn prepare_report(
        &self,
        activation: &SubagentId,
        frame: &mut ResultFrame,
        reader: rustx_declarations::capabilities::selection::SourceExposure,
    ) -> Result<Option<ChildReport>, String> {
        let (workflow, structured) = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let index = *state.index.get(activation).ok_or("unknown activation")?;
            let record = &state.records[index];
            if record.lifecycle.is_terminal()
                || record.pending_terminal.is_some()
                || record.publication_abandoned
            {
                return Err("activation already settled".into());
            }
            (
                record.ownership == SubagentOwnershipKind::Workflow,
                matches!(
                    &record.terminal,
                    Some(SubagentTerminalMode::WorkflowOutput {
                        output_schema: Some(_),
                        ..
                    })
                ),
            )
        };
        if structured {
            if frame.content.as_ref().is_none_or(|json| {
                json.len() > rustx_transcript::runtime::workflow::MAX_VALUE_BYTES
            }) {
                return Err("invalid or oversized Workflow JSON result".into());
            }
            return Ok(None);
        }
        let source = frame
            .report
            .take()
            .ok_or("missing canonical report source")?;
        if workflow && source.bytes > rustx_transcript::runtime::workflow::MAX_VALUE_BYTES as u64 {
            return Err("Workflow text result exceeds its value budget".into());
        }
        let answer = match frame.content.take() {
            None if source.bytes > REPORT_INLINE_BYTES as u64 => {
                let store = self
                    .transcript_store(activation)
                    .map_err(|_| "child history unavailable")?;
                report::resolve(&store, &source)?
            }
            Some(answer)
                if !answer.is_empty()
                    && answer.len() <= REPORT_INLINE_BYTES
                    && source.matches(&answer) =>
            {
                answer
            }
            _ => return Err("invalid inline answer or missing canonical report".into()),
        };
        if workflow {
            validate_workflow_text_size(&answer)?;
            frame.content = Some(answer);
            return Ok(None);
        }
        if answer.len() <= REPORT_INLINE_BYTES {
            frame.content = Some(answer);
            return Ok(Some(ChildReport {
                source,
                archive: None,
            }));
        }
        let store = crate::tools::ArtifactStore::new(
            self.config.conversation_id.clone(),
            self.agent_artifact_root(),
        )
        .map_err(|error| error.to_string())?;
        let artifact_id = report::seal(&store, &answer)?;
        let client_path = self.report_file(&artifact_id).await;
        let report = ChildReport {
            source,
            archive: Some(rustx_events::runtime::subagent::ReportArchive {
                artifact_id,
                client_path,
                reader,
            }),
        };
        frame.content = Some(answer[..answer.floor_char_boundary(REPORT_INLINE_BYTES)].to_owned());
        Ok(Some(report))
    }

    #[allow(clippy::too_many_lines)]
    pub(super) async fn settle_from_driver(
        &self,
        subagent_id: &SubagentId,
        settlement: PhysicalSettlement,
        reader: rustx_declarations::capabilities::selection::SourceExposure,
    ) {
        self.remove_child_interactions(subagent_id);
        if self.config.mailbox.begin_settlement_admission().is_err() {
            return;
        }
        let PhysicalSettlement {
            mut outcome,
            nested,
            runtime_root_cleanup_error,
        } = settlement;
        let workflow = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state
                .index
                .get(subagent_id)
                .map(|index| &state.records[*index])
                .filter(|record| record.ownership == SubagentOwnershipKind::Workflow)
                .map(|record| record.child_conversation_id.clone())
        };
        let jobs_unproven = match &workflow {
            Some(conversation) => !self.drain_workflow_jobs(conversation).await,
            None => false,
        };
        let settlement_diagnostic = [
            jobs_unproven.then(|| "Workflow Agent Job settlement is unconfirmed".to_owned()),
            nested.unproven_diagnostic(),
            runtime_root_cleanup_error
                .as_ref()
                .map(|detail| format!("the child physical runtime root was not removed: {detail}")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let settlement_diagnostic =
            (!settlement_diagnostic.is_empty()).then_some(settlement_diagnostic.join("; "));
        let physical_settlement_unproven =
            matches!(&outcome, PhysicalOutcome::ControlFailure { .. })
                || jobs_unproven
                || !nested.unproven.is_empty()
                || runtime_root_cleanup_error.is_some();
        let mut delivery = None;
        if !physical_settlement_unproven
            && let PhysicalOutcome::Completed(frame) = &mut outcome
            && frame.status == ChildResultStatus::Succeeded
        {
            let report = self
                .prepare_report(subagent_id, frame, reader)
                .await
                .and_then(|report| {
                    if let (Some(conversation), Some(content)) =
                        (&workflow, frame.content.as_deref())
                    {
                        self.validate_workflow_job_result(conversation, content)?;
                    }
                    Ok(report)
                });
            match report {
                Ok(report) => delivery = report,
                Err(error) => {
                    frame.status = ChildResultStatus::Failed;
                    frame.content = None;
                    frame.diagnostic = Some(format!("child report delivery failed: {error}"));
                }
            }
        }
        #[cfg(test)]
        let terminal_authority_hook = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.terminal_authority_hook.clone()
        };
        #[cfg(test)]
        if let Some(hook) = terminal_authority_hook {
            hook.wait();
        }
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(&index) = state.index.get(subagent_id) else {
                return;
            };
            if state.records[index].lifecycle.is_terminal()
                || state.records[index].publication_abandoned
            {
                return;
            }
            let record = &mut state.records[index];
            let deadline_task = record.deadline_task.take();
            record.observation.settle_neutral();
            let cancelling = matches!(record.lifecycle, SubagentLifecycle::Cancelling);
            let workflow_output = record.ownership == SubagentOwnershipKind::Workflow;
            let timestamp = self.config.clock.now();
            let candidate = match outcome {
                PhysicalOutcome::Completed(frame) => {
                    match (workflow_output, cancelling, frame.status) {
                        (true, _, super::super::ipc::ChildResultStatus::Succeeded)
                        | (false, false, super::super::ipc::ChildResultStatus::Succeeded) => {
                            TerminalCandidate {
                                physical_settlement_proven: false,
                                state: TerminalState::Succeeded,
                                content: frame.content,
                                report: delivery,
                                workflow_value: None,
                                diagnostic: None,
                                reason: None,
                                timestamp,
                            }
                        }
                        (
                            _,
                            false,
                            ChildResultStatus::Failed
                            | ChildResultStatus::TimedOut
                            | ChildResultStatus::LimitExceeded,
                        ) => TerminalCandidate {
                            physical_settlement_proven: false,
                            state: match frame.status {
                                ChildResultStatus::TimedOut => TerminalState::TimedOut,
                                ChildResultStatus::LimitExceeded => TerminalState::LimitExceeded,
                                _ => TerminalState::Failed,
                            },
                            content: None,
                            report: None,
                            workflow_value: None,
                            diagnostic: Some(bound_utf8(
                                frame
                                    .diagnostic
                                    .unwrap_or_else(|| "the child attempt failed".to_owned()),
                                MAX_DIAGNOSTIC_BYTES,
                            )),
                            reason: None,
                            timestamp,
                        },
                        (_, false, super::super::ipc::ChildResultStatus::Cancelled) => {
                            TerminalCandidate {
                                physical_settlement_proven: false,
                                state: TerminalState::Cancelled,
                                content: None,
                                report: None,
                                workflow_value: None,
                                diagnostic: None,
                                reason: None,
                                timestamp,
                            }
                        }
                        (_, true, _) => TerminalCandidate {
                            physical_settlement_proven: false,
                            state: TerminalState::Cancelled,
                            content: None,
                            report: None,
                            workflow_value: None,
                            diagnostic: None,
                            reason: record.cancel_reason,
                            timestamp,
                        },
                    }
                }
                PhysicalOutcome::Lost {
                    diagnostic,
                    cancellation_delivered,
                    ..
                } => {
                    if physical_settlement_unproven {
                        TerminalCandidate {
                            physical_settlement_proven: false,
                            state: TerminalState::Failed,
                            content: None,
                            report: None,
                            workflow_value: None,
                            diagnostic: Some(bound_utf8(diagnostic, MAX_DIAGNOSTIC_BYTES)),
                            reason: None,
                            timestamp,
                        }
                    } else if cancelling && cancellation_delivered {
                        TerminalCandidate {
                            physical_settlement_proven: false,
                            state: TerminalState::Cancelled,
                            content: None,
                            report: None,
                            workflow_value: None,
                            diagnostic: None,
                            reason: record.cancel_reason,
                            timestamp,
                        }
                    } else {
                        TerminalCandidate {
                            physical_settlement_proven: false,
                            state: TerminalState::Interrupted,
                            content: None,
                            report: None,
                            workflow_value: None,
                            diagnostic: Some(bound_utf8(diagnostic, MAX_DIAGNOSTIC_BYTES)),
                            reason: None,
                            timestamp,
                        }
                    }
                }
                PhysicalOutcome::ControlFailure { diagnostic } => TerminalCandidate {
                    physical_settlement_proven: false,
                    state: TerminalState::Failed,
                    content: None,
                    report: None,
                    workflow_value: None,
                    diagnostic: Some(bound_utf8(diagnostic, MAX_DIAGNOSTIC_BYTES)),
                    reason: None,
                    timestamp,
                },
            };
            let candidate = match settlement_diagnostic {
                None => candidate,
                Some(diagnostic) if physical_settlement_unproven => {
                    let diagnostic = match candidate.diagnostic {
                        Some(existing) => format!("{existing}; {diagnostic}"),
                        None => diagnostic,
                    };
                    TerminalCandidate {
                        physical_settlement_proven: false,
                        state: TerminalState::Failed,
                        content: None,
                        report: None,
                        workflow_value: None,
                        diagnostic: Some(bound_utf8(
                            format!(
                                "required child physical settlement was not proven: {diagnostic}"
                            ),
                            MAX_DIAGNOSTIC_BYTES,
                        )),
                        reason: None,
                        timestamp: candidate.timestamp,
                    }
                }
                Some(diagnostic) => TerminalCandidate {
                    diagnostic: Some(bound_utf8(
                        match candidate.diagnostic {
                            Some(existing) => format!("{existing}; {diagnostic}"),
                            None => diagnostic,
                        },
                        MAX_DIAGNOSTIC_BYTES,
                    )),
                    ..candidate
                },
            };
            let mut candidate = validate_workflow_candidate(
                record
                    .terminal
                    .as_ref()
                    .expect("a live driver owns its frozen terminal protocol"),
                candidate,
            );
            candidate.physical_settlement_proven = !physical_settlement_unproven;
            record.physical_settlement_proven = candidate.physical_settlement_proven;
            record.lifecycle = SubagentLifecycle::PublishingTerminal;
            record.steer_tickets.clear();
            record.detail = candidate.diagnostic.as_deref().map(Arc::from).or_else(|| {
                candidate
                    .reason
                    .map(|reason| Arc::from(reason_text(reason)))
            });
            if candidate.state == TerminalState::Succeeded {
                record
                    .terminal_workflow_value
                    .clone_from(&candidate.workflow_value);
            }
            record.pending_terminal = Some(candidate);
            abort_deadline_task(deadline_task);
        }
        self.publish_terminal(subagent_id);
    }

    fn publish_terminal(&self, subagent_id: &SubagentId) {
        let Err(initial_failure) = self.retry_terminal_publication(subagent_id) else {
            return;
        };
        let registry = self.clone_for_task();
        let id = subagent_id.clone();
        tokio::spawn(async move {
            let mut diagnostic = initial_failure;
            for _ in 0..2 {
                match registry.retry_terminal_publication(&id) {
                    Ok(true) => return,
                    Ok(false) => {}
                    Err(error) => diagnostic = error,
                }
            }
            registry.report_terminal_publication_failure(&id, &diagnostic);
        });
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn retry_terminal_publication(
        &self,
        subagent_id: &SubagentId,
    ) -> Result<bool, String> {
        enum Append {
            Normal(
                Box<(
                    rustx_session::InboundDraft,
                    rustx_events::types::RuntimeEventEnvelope,
                )>,
            ),
            Workflow(
                Box<(
                    rustx_events::types::RuntimeEventEnvelope,
                    Option<rustx_events::types::RuntimeEventEnvelope>,
                )>,
            ),
        }
        let _settlement = self
            .config
            .mailbox
            .begin_settlement_admission()
            .map_err(|error| format!("terminal settlement admission failed: {error}"))?;
        let (candidate, append) = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(&index) = state.index.get(subagent_id) else {
                return Ok(true);
            };
            let record = &state.records[index];
            if record.lifecycle.is_terminal() {
                return Ok(true);
            }
            let Some(candidate) = record.pending_terminal.clone() else {
                return Ok(true);
            };
            if state.terminal_inflight.contains(subagent_id) {
                return Ok(false);
            }
            let append = if record.ownership == SubagentOwnershipKind::Workflow {
                let event = terminal_settlement(
                    &self.config.conversation_id,
                    subagent_id,
                    &record.child_agent_id,
                    candidate.state,
                    candidate.physical_settlement_proven,
                    candidate.timestamp,
                );
                let output =
                    if candidate.state == TerminalState::Succeeded {
                        match (candidate.workflow_value.clone(), &record.terminal) {
                            (
                                Some(value),
                                Some(SubagentTerminalMode::WorkflowOutput {
                                    workflow_id,
                                    run_id,
                                    node_id,
                                    ..
                                }),
                            ) => Some(workflow_output_event(
                                &self.config.conversation_id,
                                subagent_id,
                                workflow_id,
                                run_id,
                                node_id,
                                value,
                                candidate.timestamp,
                            )),
                            _ => return Err(
                                "a successful Workflow terminal candidate has no validated value"
                                    .to_owned(),
                            ),
                        }
                    } else {
                        None
                    };
                Append::Workflow(Box::new((event, output)))
            } else {
                let (draft, event) = terminal_publication(
                    &self.config.conversation_id,
                    subagent_id,
                    &record.child_agent_id,
                    candidate.state,
                    terminal_blocks(&self.config.conversation_id, record, &candidate),
                    candidate.report.clone(),
                    candidate.physical_settlement_proven,
                    candidate.timestamp,
                );
                Append::Normal(Box::new((draft, event)))
            };
            // PublishingTerminal pins the immutable candidate; cancellation
            // cannot rewrite it. This explicit claim excludes another append
            // while the registry mutex is released for SQLite.
            state.terminal_inflight.insert(subagent_id.clone());
            (candidate, append)
        };
        let _claim = TerminalPublicationClaim {
            registry: self.clone(),
            activation: subagent_id.clone(),
        };
        crate::runtime::process_death::reach("after:subagent_physical_settlement");
        let result = match append {
            Append::Normal(payload) => {
                let (draft, event) = *payload;
                self.config
                    .mailbox
                    .accept_subagent_terminal(draft, event)
                    .map_err(|error| error.to_string())
            }
            Append::Workflow(payload) => {
                let (event, output) = *payload;
                match output {
                    Some(output) => self
                        .config
                        .mailbox
                        .commit_workflow_agent_terminal(event, output)
                        .map(|(terminal, _)| terminal)
                        .map_err(|error| error.to_string()),
                    None => self
                        .config
                        .mailbox
                        .commit_subagent_terminal(event)
                        .map_err(|error| error.to_string()),
                }
            }
        };
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(&index) = state.index.get(subagent_id) else {
            return Ok(true);
        };
        if state.records[index].lifecycle.is_terminal() {
            return Ok(true);
        }
        debug_assert!(state.terminal_inflight.contains(subagent_id));
        match result {
            Ok(committed) => {
                let record = &mut state.records[index];
                record.lifecycle = SubagentLifecycle::from_terminal(
                    candidate.state,
                    candidate.physical_settlement_proven,
                );
                record.physical_settlement_proven = candidate.physical_settlement_proven;
                record.pending_terminal = None;
                record.publication_abandoned = false;
                record.notification = if record.ownership == SubagentOwnershipKind::Workflow {
                    NotificationState::None
                } else {
                    NotificationState::Delivered
                };
                publish_committed_snapshot(&mut state, &self.state_version, index, &committed);
                Ok(true)
            }
            Err(error) => {
                state.records[index].notification = NotificationState::Failed;
                publish_snapshot(&mut state, &self.state_version, index);
                Err(error)
            }
        }
    }

    fn report_terminal_publication_failure(&self, subagent_id: &SubagentId, diagnostic: &str) {
        let Ok(_settlement) = self.config.mailbox.begin_settlement_admission() else {
            return;
        };
        let sink = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.failure_sink.clone()
        };
        if let Some(sink) = sink {
            sink.terminal_publication_failed(subagent_id, diagnostic);
        }
        self.mark_publication_abandoned(subagent_id);
    }

    fn mark_publication_abandoned(&self, subagent_id: &SubagentId) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(&index) = state.index.get(subagent_id) else {
            return;
        };
        if state.records[index].lifecycle.is_terminal()
            || state.terminal_inflight.contains(subagent_id)
        {
            return;
        }
        state.records[index].publication_abandoned = true;
        publish_snapshot(&mut state, &self.state_version, index);
    }
}

//! Model waits observe the durable inbox without adopting it or taking the
//! coordinator's wake permit. A targeted wait owns one activation capture.
use super::{
    AgentControlError, AgentId, AgentState, CapturedAgentActivation, PoisonError, SubagentId,
    SubagentRegistry, SubagentSnapshot,
};
use crate::durable::wait::{Observation, ObservationClaim, ObservationClaims};
use crate::message::types::{InboundKind, UserContentBlock, UserSource};
use crate::runtime::cancellation::ExecutionCancellation;
use crate::runtime::subagent::{terminal_message_id, terminal_notice_message_id};
use crate::runtime::wait::{NativeWait, failure, remaining};
use crate::tools::types::ToolExecutionResult;
use std::time::Duration;

pub(crate) enum AgentWaitEvent {
    Completed(Box<SubagentSnapshot>),
    NoActivation(AgentId),
    Message {
        agent_id: Option<AgentId>,
        summary: String,
    },
    UserInput(Option<(AgentId, SubagentId, AgentState)>),
    TimedOut(Option<(AgentId, SubagentId, AgentState)>),
}

impl SubagentRegistry {
    #[cfg(test)]
    fn agent_capture(
        &self,
        id: Option<&AgentId>,
    ) -> Result<Option<CapturedAgentActivation>, AgentControlError> {
        id.map(|id| self.select_activation(id, super::ActivationSelection::Wait))
            .transpose()
    }

    pub(crate) async fn observe_agent(
        &self,
        bound: Option<&super::BoundAgentTarget>,
        timeout: Duration,
        wait: NativeWait,
        cancellation: &ExecutionCancellation,
        project: fn(
            &SubagentRegistry,
            Result<AgentWaitEvent, AgentControlError>,
        ) -> ToolExecutionResult,
    ) -> ToolExecutionResult {
        let id = bound.map(|b| &b.agent);
        let previous = match wait.store.observation_wait(&wait.owner) {
            Ok(record) => record,
            Err(error) => return failure(cancellation, error),
        };
        let (record, capture) = if let Some(record) = previous {
            let Observation::Agent {
                target,
                activations,
                ..
            } = &record.subject
            else {
                return failure(cancellation, "agent observation changed");
            };
            if target.as_ref() != id || Duration::from_millis(record.timeout_ms) != timeout {
                return failure(cancellation, "agent target or timeout changed");
            }
            if let Some(result) = record.result {
                return *result;
            }
            let capture = id.map(|_| CapturedAgentActivation {
                id: activations.first().cloned(),
                admission: None,
            });
            (record, capture)
        } else {
            let capture = bound.and_then(|b| b.capture.clone());
            let subject = {
                let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                let activations = if let Some(capture) = &capture {
                    capture.id.iter().cloned().collect()
                } else {
                    state
                        .agents
                        .values()
                        .map(|agent| {
                            agent
                                .resuming
                                .as_ref()
                                .map_or(&agent.latest_activation, |reservation| {
                                    &reservation.activation_id
                                })
                                .clone()
                        })
                        .collect()
                };
                Observation::Agent {
                    target: id.cloned(),
                    activations,
                    start: ObservationClaims {
                        message: state.reported_message,
                        human_input: state.reported_user_input,
                    },
                }
            };
            let Ok(ms) = u64::try_from(timeout.as_millis()) else {
                return project(
                    self,
                    Err(AgentControlError::Admission(
                        "wait_agent timeout exceeds clock range".into(),
                    )),
                );
            };
            match wait.store.register_observation(&wait.owner, subject, ms) {
                Ok(record) => (record, capture),
                Err(error) => return failure(cancellation, error),
            }
        };
        let deadline = tokio::time::Instant::now() + remaining(&record);
        let Observation::Agent { start, .. } = record.subject else {
            return failure(cancellation, "invalid agent observation");
        };
        let _registration = wait.ready();
        loop {
            let mut claims = match wait.store.observation_claims() {
                Ok(claims) => claims,
                Err(error) => return failure(cancellation, error),
            };
            claims.message = claims.message.max(start.message);
            claims.human_input = claims.human_input.max(start.human_input);
            let mut claim = None;
            let timeout = deadline.saturating_duration_since(tokio::time::Instant::now());
            let result = tokio::select! {
                biased;
                () = cancellation.cancelled() => crate::tools::native::support::cancelled_result(cancellation.reason()),
                result = self.select_agent_event(id, capture.clone(), timeout, Some(claims), &mut claim) => project(self, result),
            };
            match wait.store.settle_observation(&wait.owner, &result, claim) {
                Ok(true) => return result,
                Ok(false) => {}
                Err(error) => return failure(cancellation, error),
            }
        }
    }

    pub(crate) async fn wait_bound(
        &self,
        bound: Option<&super::BoundAgentTarget>,
        timeout: Duration,
    ) -> Result<AgentWaitEvent, AgentControlError> {
        self.select_agent_event(
            bound.map(|b| &b.agent),
            bound.and_then(|b| b.capture.clone()),
            timeout,
            None,
            &mut None,
        )
        .await
    }

    #[cfg(test)]
    pub(crate) async fn wait_agent_event(
        &self,
        id: Option<&AgentId>,
        timeout: Duration,
    ) -> Result<AgentWaitEvent, AgentControlError> {
        self.select_agent_event(id, self.agent_capture(id)?, timeout, None, &mut None)
            .await
    }

    async fn select_agent_event(
        &self,
        id: Option<&AgentId>,
        captured: Option<CapturedAgentActivation>,
        timeout: Duration,
        claimed: Option<ObservationClaims>,
        claim: &mut Option<ObservationClaim>,
    ) -> Result<AgentWaitEvent, AgentControlError> {
        let mut inbox = self.config.mailbox.subscribe_pending();
        let target = id.zip(captured.as_ref().and_then(|capture| capture.id.clone()));
        let observed = || {
            target
                .as_ref()
                .map(|(id, activation)| {
                    let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                    let agent = state.agents.get(*id).ok_or(AgentControlError::Settlement)?;
                    let current = agent
                        .resuming
                        .as_ref()
                        .map_or(&agent.latest_activation, |reservation| {
                            &reservation.activation_id
                        });
                    // A later resume can win between the settlement poll and this
                    // observation. Its state must not be attributed to the capture.
                    let observed = if current == activation {
                        Self::agent_state_locked(&state, id).ok_or(AgentControlError::Settlement)?
                    } else {
                        AgentState::Inactive
                    };
                    if observed == AgentState::Unavailable {
                        return Err(AgentControlError::Settlement);
                    }
                    Ok(((*id).clone(), activation.clone(), observed))
                })
                .transpose()
        };
        if captured.as_ref().is_some_and(|c| c.id.is_none())
            && let Some(id) = id
        {
            return Ok(AgentWaitEvent::NoActivation(id.clone()));
        }
        if timeout.is_zero() {
            return Ok(AgentWaitEvent::TimedOut(observed()?));
        }
        let settlement = async {
            let Some((id, capture)) = id.zip(captured) else {
                return std::future::pending().await;
            };
            // A pre-crash observer still owns its exact interrupted activation.
            // Fresh waits after reconciliation capture absence instead.
            if let Some(activation) = capture.id.as_ref()
                && let Some(snapshot) = self.snapshot(activation)
                && snapshot.is_settled()
                && snapshot.state == crate::runtime::subagent::SubagentState::Interrupted
            {
                return Ok(AgentWaitEvent::Completed(Box::new(snapshot)));
            }
            let result = self.settle_captured_agent(id, false, Ok(capture)).await?;
            Ok(match result.outcome {
                Some(snapshot) => AgentWaitEvent::Completed(Box::new(snapshot)),
                None => AgentWaitEvent::NoActivation(result.agent_id),
            })
        };
        let pending = async {
            // Terminal publication wakes the mailbox just before the registry
            // records its proof. Observe both watches before the first read.
            let mut registry = self.state_version.subscribe();
            loop {
                inbox.borrow_and_update();
                registry.borrow_and_update();
                if let Some(event) = self.pending_agent_event(id.is_some(), claimed, claim)? {
                    return Ok(match event {
                        AgentWaitEvent::UserInput(_) => AgentWaitEvent::UserInput(observed()?),
                        other => other,
                    });
                }
                tokio::select! {
                    result = inbox.changed() => result,
                    result = registry.changed(), if id.is_none() => result,
                }
                .map_err(|_| AgentControlError::Settlement)?;
            }
        };
        match tokio::time::timeout(timeout, async {
            tokio::select! {
                biased;
                result = settlement => result,
                result = pending => result,
            }
        })
        .await
        {
            Ok(result) => result,
            Err(_) => Ok(AgentWaitEvent::TimedOut(observed()?)),
        }
    }

    fn pending_agent_event(
        &self,
        targeted: bool,
        claimed: Option<ObservationClaims>,
        claim: &mut Option<ObservationClaim>,
    ) -> Result<Option<AgentWaitEvent>, AgentControlError> {
        let Some(mut batch) = self
            .config
            .mailbox
            .select_pending_batch()
            .map_err(|error| AgentControlError::Admission(error.to_string()))?
        else {
            return Ok(None);
        };
        // Queue promotion changes adoption order. Watermarks advance in
        // acceptance order, so a newer steer cannot hide an older queued item.
        batch.items.sort_unstable_by_key(|item| item.sequence);
        // Only claiming a wakeup is serialized. The canonical batch stays
        // intact for the Agent Loop, even after the observing script exits.
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        for (index, item) in batch.items.iter().enumerate() {
            let message = &item.message;
            let sequence = item.sequence.get();
            if !matches!(
                message.kind,
                InboundKind::Message | InboundKind::QueuedMessage
            ) {
                continue;
            }
            if message.source == UserSource::Human {
                if sequence > claimed.map_or(state.reported_user_input, |claims| claims.human_input)
                {
                    if claimed.is_some() {
                        *claim = Some(ObservationClaim::HumanInput(sequence));
                    } else {
                        state.reported_user_input = sequence;
                    }
                    return Ok(Some(AgentWaitEvent::UserInput(None)));
                }
                continue;
            }
            if targeted
                || sequence <= claimed.map_or(state.reported_message, |claims| claims.message)
            {
                continue;
            }
            if let Some(record) = state.records.iter().rev().find(|record| {
                message.id == terminal_message_id(&record.subagent_id)
                    || message.id == terminal_notice_message_id(&record.subagent_id)
            }) {
                let snapshot = record.snapshot();
                if !snapshot.state.is_terminal() && !record.publication_abandoned {
                    // Keep the watermark behind this notice until the terminal
                    // proof is visible under the same registry lock.
                    return Ok(None);
                }
                // Success publishes a runtime notice and its adjacent child
                // report in one transaction. They are one completion wake.
                let last = batch
                    .items
                    .get(index + 1)
                    .filter(|next| next.message.id == terminal_message_id(&snapshot.subagent_id))
                    .map_or(sequence, |next| next.sequence.get());
                if claimed.is_some() {
                    *claim = Some(ObservationClaim::Message(last));
                } else {
                    state.reported_message = last;
                }
                if !snapshot.is_settled() {
                    return Err(AgentControlError::Settlement);
                }
                return Ok(Some(AgentWaitEvent::Completed(Box::new(snapshot))));
            }
            if claimed.is_some() {
                *claim = Some(ObservationClaim::Message(sequence));
            } else {
                state.reported_message = sequence;
            }
            let agent_id = match &message.source {
                UserSource::Agent { agent_id } => Some(agent_id.clone()),
                _ => None,
            };
            let summary = message
                .content
                .iter()
                .find_map(|block| match block {
                    UserContentBlock::Text(text) => Some(text.text.chars().take(256).collect()),
                    _ => None,
                })
                .unwrap_or_else(|| "New inbox message".to_owned());
            return Ok(Some(AgentWaitEvent::Message { agent_id, summary }));
        }
        Ok(None)
    }
}

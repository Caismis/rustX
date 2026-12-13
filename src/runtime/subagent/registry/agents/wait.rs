//! Model waits observe the durable inbox without adopting it or taking the
//! coordinator's wake permit. A targeted wait owns one activation capture.
use super::{
    AgentControlError, AgentId, AgentState, PoisonError, SubagentId, SubagentRegistry,
    SubagentSnapshot,
};
use crate::message::types::{InboundKind, UserContentBlock, UserSource};
use crate::runtime::identity::MessageId;
use crate::runtime::subagent::{terminal_message_id, terminal_notice_message_id};
use std::time::Duration;

pub(crate) enum AgentWaitEvent {
    Completed(Box<SubagentSnapshot>),
    NoActivation(AgentId),
    Message {
        agent_id: Option<AgentId>,
        message_id: MessageId,
        summary: String,
    },
    UserInput(Option<(AgentId, SubagentId, AgentState)>),
    TimedOut(Option<(AgentId, SubagentId, AgentState)>),
}

impl SubagentRegistry {
    pub(crate) async fn wait_agent_event(
        &self,
        id: Option<&AgentId>,
        timeout: Duration,
    ) -> Result<AgentWaitEvent, AgentControlError> {
        let mut inbox = self.config.mailbox.subscribe_pending();
        let captured = id
            .map(|id| self.capture_agent_activation(id, false))
            .transpose()?;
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
        let settlement = async {
            let Some((id, capture)) = id.zip(captured) else {
                return std::future::pending().await;
            };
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
                if let Some(event) = self.pending_agent_event(id.is_some())? {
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
                if sequence > state.reported_user_input {
                    state.reported_user_input = sequence;
                    return Ok(Some(AgentWaitEvent::UserInput(None)));
                }
                continue;
            }
            if targeted || sequence <= state.reported_message {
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
                state.reported_message = batch
                    .items
                    .get(index + 1)
                    .filter(|next| next.message.id == terminal_message_id(&snapshot.subagent_id))
                    .map_or(sequence, |next| next.sequence.get());
                if !snapshot.is_settled()
                    || snapshot.state == crate::runtime::subagent::SubagentState::Interrupted
                {
                    return Err(AgentControlError::Settlement);
                }
                return Ok(Some(AgentWaitEvent::Completed(Box::new(snapshot))));
            }
            state.reported_message = sequence;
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
            return Ok(Some(AgentWaitEvent::Message {
                agent_id,
                message_id: message.id.clone(),
                summary,
            }));
        }
        Ok(None)
    }
}

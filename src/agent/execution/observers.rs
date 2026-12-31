use super::{AgentExecution, terminal::Terminal};
use crate::durable::{ConversationStoreError, hooks::HookOccurrence};
use crate::message::types::{
    AssistantContentBlock, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use crate::model::finish::ModelFinishReason;
use crate::runtime::hooks::lifecycle::{LifecycleHooks, PhaseIdentity, PhaseInput};
use crate::runtime::identity::{MessageId, TurnId};
use rustx_types::hooks::{HookDecision, HookOutcome, HookPhase};
use rustx_types::model::input::HookContextCandidate;
use serde_json::{Value, json};

fn prefix<'a>(parts: impl Iterator<Item = &'a str>) -> (String, bool) {
    let mut result = String::new();
    for part in parts {
        let keep = part.floor_char_boundary(8192 - result.len());
        result.push_str(&part[..keep]);
        if keep < part.len() {
            return (result, true);
        }
    }
    (result, false)
}

pub(super) fn assistant_prefix(content: &[AssistantContentBlock]) -> (String, bool) {
    prefix(content.iter().filter_map(|part| match part {
        AssistantContentBlock::Text(text) => Some(text.text.as_str()),
        _ => None,
    }))
}

fn human_event(message: Option<&UserMessageBlock>) -> Value {
    let (user, truncated) = prefix(message.into_iter().flat_map(|m| &m.content).filter_map(
        |part| match part {
            UserContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        },
    ));
    json!({"user_message_id": message.map(|m| &m.id), "user": user, "user_truncated": truncated})
}

fn input(event: Value) -> PhaseInput {
    PhaseInput {
        builtin_name: None,
        call_id: None,
        tool_id: None,
        event,
    }
}

impl AgentExecution<'_> {
    fn observer_hooks(&self) -> Option<&LifecycleHooks> {
        self.tool_runtime
            .hooks
            .as_deref()
            .filter(|hooks| self.workflow_output.is_none() && hooks.parent.is_none())
    }

    async fn lookup_context(
        &self,
        inbound: &[MessageBlock],
    ) -> Result<Vec<HookContextCandidate>, ConversationStoreError> {
        let Some(hooks) = self.observer_hooks() else {
            return Ok(Vec::new());
        };
        let attempt = &self.request.attempt_id;
        let conversation = &self.request.conversation_id;
        let key = format!("{attempt}:before_model_request:{}", self.turn);
        let owner = uuid::Uuid::new_v4().to_string();
        let existing = self.store.read_hook_occurrence(&key)?;
        let policy = hooks.policy();
        let phase = HookPhase::BeforeModelRequest;
        if existing.is_none() && !policy.hooks.iter().any(|r| r.enabled && r.phase == phase) {
            return Ok(Vec::new());
        }
        let selected = inbound.iter().rev().find_map(|message| match message {
            MessageBlock::User(user)
                if user.source == UserSource::Human
                    && user.kind == crate::message::types::InboundKind::Message =>
            {
                Some(user)
            }
            _ => None,
        });
        let prior = if selected.is_none() {
            self.store.latest_attempt_human(attempt)?
        } else {
            None
        };
        let event = human_event(selected.or(prior.as_ref()));
        let plan = if let Some(existing) = existing {
            self.store.recover_hook_owner(&key, &owner)?;
            if existing.rules.first().is_some_and(|rule| {
                ["user_message_id", "user", "user_truncated"]
                    .iter()
                    .any(|field| rule.input[*field] != event[*field])
            }) {
                for ordinal in 0..existing.rules.len() {
                    self.store.retire_hook_run(
                        &key,
                        ordinal,
                        rustx_types::hooks::HookDisposition::DisplacedByRevision,
                    )?;
                }
                return Ok(Vec::new());
            }
            existing
        } else {
            let identity = PhaseIdentity {
                ledger_anchor: None,
                phase,
                conversation,
                attempt: Some(attempt),
                turn: Some(TurnId::new(self.turn.to_string())),
                key,
            };
            let Some(plan) = hooks.freeze(&policy, identity, &[input(event)]).await else {
                return Ok(Vec::new());
            };
            self.store
                .reserve_hook_occurrence(&plan, Some(chrono::Utc::now()))?;
            plan
        };
        hooks
            .chain_owned(
                &*self.store,
                &plan,
                None,
                std::time::Instant::now(),
                self.cancellation.signal(),
                &owner,
            )
            .await?;
        Ok(self
            .store
            .read_hook_runs(&plan.key)?
            .into_iter()
            .enumerate()
            .filter(|(_, run)| {
                run.disposition != Some(rustx_types::hooks::HookDisposition::DisplacedByRevision)
            })
            .map(|(ordinal, run)| HookContextCandidate {
                run_id: plan.run_id(conversation, ordinal),
                scoped_rule_id: run.rule.scoped_rule_id,
                text: match run.outcome {
                    Some(HookOutcome::Returned {
                        reply: HookDecision::AdditionalContext { text },
                    }) => Some(text),
                    _ => None,
                },
            })
            .collect())
    }

    pub(super) async fn before_model_request(
        &mut self,
        inbound: &[MessageBlock],
    ) -> Result<Vec<HookContextCandidate>, Terminal> {
        let candidates = self
            .lookup_context(inbound)
            .await
            .map_err(|e| self.durable_failure_terminal("prepare BeforeModelRequest", &e))?;
        if self.cancellation.is_cancelled() {
            return Err(self.cancelled_terminal());
        }
        Ok(candidates)
    }

    pub(super) async fn run_completion_observers(&mut self) {
        if self.precommitted_terminal.is_some()
            && let Some(plan) = self.after_run.take()
            && let Some(hooks) = self.observer_hooks()
            && let Err(error) = hooks
                .chain(
                    &*self.store,
                    &plan,
                    None,
                    std::time::Instant::now(),
                    hooks.after_run_shutdown.clone(),
                )
                .await
        {
            self.record_event_failure(&error);
        }
    }

    pub(super) async fn plan_after_run(
        &self,
        message: &MessageId,
        content: Option<&[AssistantContentBlock]>,
        reason: &ModelFinishReason,
    ) -> Result<Option<HookOccurrence>, ConversationStoreError> {
        let Some(hooks) = self.observer_hooks() else {
            return Ok(None);
        };
        let policy = hooks.policy();
        let phase = HookPhase::AfterRun;
        if !policy.hooks.iter().any(|r| r.enabled && r.phase == phase) {
            return Ok(None);
        }
        let attempt = &self.request.attempt_id;
        let mut event = human_event(self.store.latest_attempt_human(attempt)?.as_ref());
        let (assistant, truncated) = if let Some(content) = content {
            assistant_prefix(content)
        } else {
            let messages = self.store.load_messages(std::slice::from_ref(message))?;
            let [MessageBlock::Assistant(answer)] = messages.as_slice() else {
                return Err(ConversationStoreError::InvalidReference(
                    "missing Stop answer".into(),
                ));
            };
            assistant_prefix(&answer.content)
        };
        event["assistant_message_id"] = json!(message);
        event["assistant"] = json!(assistant);
        event["assistant_truncated"] = json!(truncated);
        event["finish_reason"] = json!(reason)["type"].clone();
        let identity = PhaseIdentity {
            ledger_anchor: Some(message),
            phase,
            conversation: &self.request.conversation_id,
            attempt: Some(attempt),
            turn: Some(TurnId::new(self.turn.to_string())),
            key: format!("{attempt}:after_run"),
        };
        Ok(hooks.freeze(&policy, identity, &[input(event)]).await)
    }
}

#[cfg(test)]
mod tests;

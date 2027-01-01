use super::{
    ConversationStatistics, NativeFacts, RuntimeEvent, RuntimeEventEnvelope, StatisticsLayout,
    StoreError, completes_response, contribution::Contribution, elapsed_ms, requires_statistics,
};
use std::collections::HashMap;

#[derive(Default)]
pub(in crate::sqlite) struct MountedStatistics {
    through: u64,
    pub(super) state: StatisticsLayout,
    active: Option<ActiveAttempt>,
}

// Only unmatched starts and the existence of an assistant commit are needed
// across batches. Provider identifiers can be arbitrarily large.
#[derive(Default)]
struct ActiveAttempt {
    assistant: bool,
    tools: HashMap<rustx_identity::ToolCallId, chrono::DateTime<chrono::Utc>>,
}

#[cfg(any(test, feature = "test-hooks"))]
pub(in crate::sqlite) fn mount(
    validated: &super::super::observation::ValidatedCut<'_, '_>,
) -> Result<MountedStatistics, StoreError> {
    super::layout(
        validated.connection()?,
        validated.expected().read.journal,
        validated.head.lineage,
    )
}

impl MountedStatistics {
    pub(super) fn at(through: u64, state: StatisticsLayout) -> Self {
        Self {
            through,
            state,
            active: None,
        }
    }

    pub(in crate::sqlite) fn replay(
        &mut self,
        db: &super::Connection,
        event: &RuntimeEventEnvelope,
    ) -> Result<(), StoreError> {
        if !self.fold(event)?
            && let Some(attempt) = &event.attempt_id
        {
            self.active = None;
            Contribution::capture(
                &NativeFacts::read(db, event, attempt)?,
                |stats| super::contribution::clock_matches(db, stats, attempt),
                event,
                attempt,
                &self.state,
            )?
            .apply(&mut self.state)?;
        }
        Ok(())
    }

    pub(in crate::sqlite) fn active(&self) -> Option<&rustx_identity::AttemptId> {
        self.state
            .statistics
            .latest_turn
            .as_ref()
            .filter(|clock| clock.ended_at.is_none())
            .and_then(|clock| clock.attempt_id.as_ref())
    }

    pub(in crate::sqlite) fn statistics(&self) -> ConversationStatistics {
        self.state.statistics.clone()
    }

    /// A gap or a seed inside the current attempt lacks predecessor evidence.
    /// The caller must refresh at a validated cut before publishing.
    pub(in crate::sqlite) fn push(
        &mut self,
        event: &RuntimeEventEnvelope,
    ) -> Result<bool, StoreError> {
        if self.through.checked_add(1) != Some(event.sequence) {
            return Ok(false);
        }
        if !self.fold(event)? {
            return Ok(false);
        }
        self.through = event.sequence;
        Ok(true)
    }

    fn fold(&mut self, event: &RuntimeEventEnvelope) -> Result<bool, StoreError> {
        if requires_statistics(event)
            && let Some(attempt) = &event.attempt_id
        {
            if matches!(event.event, RuntimeEvent::AttemptStarted { .. }) {
                if attempt.as_str().len() > super::INLINE_ID_BYTES {
                    return Ok(false);
                }
                self.active = Some(ActiveAttempt::default());
            } else if self
                .state
                .statistics
                .latest_turn
                .as_ref()
                .and_then(|clock| clock.attempt_id.as_ref())
                != Some(attempt)
            {
                return Ok(false);
            }
            let Some(active) = &mut self.active else {
                return Ok(false);
            };
            let mut facts = NativeFacts::default();
            match &event.event {
                RuntimeEvent::AssistantMessageCommitted { .. } => active.assistant = true,
                RuntimeEvent::ToolExecutionStarted { tool_call_id, .. } => {
                    if tool_call_id.as_str().len() > super::INLINE_ID_BYTES {
                        return Ok(false);
                    }
                    active.tools.insert(tool_call_id.clone(), event.timestamp);
                }
                RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. }
                | RuntimeEvent::ToolExecutionFailed { tool_call_id, .. } => {
                    facts.tool_span = active
                        .tools
                        .remove(tool_call_id)
                        .map(|start| elapsed_ms(start, event.timestamp));
                }
                outcome => {
                    facts.completed_response = active.assistant && completes_response(outcome);
                }
            }
            // A mounted start sets both clocks to the checked active identity.
            let contribution =
                Contribution::capture(&facts, |_| Ok(true), event, attempt, &self.state)?;
            contribution.apply(&mut self.state)?;
            if contribution.terminal() {
                self.active = None;
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::RuntimeEvent;
    use crate::observation::statistics::StatisticsFold;
    use crate::sqlite::observation_statistics::{MountedStatistics, mount};
    use crate::sqlite::test_support::envelope;
    use rustx_identity::{AttemptId, ConversationId, MessageId, ToolCallId, ToolId, TurnId};
    use rustx_model::{
        snapshot::{ModelRequestOwner, RequestIdentity},
        types::ModelUsage,
    };
    use rustx_transcript::{model::finish::ModelFinishReason, runtime::types::CancellationReason};

    #[test]
    fn mounted_history_matches_cold_statistics_at_each_tool_turn_cut() {
        use crate::sqlite::test_support::{append_completed_turns, store};
        let store = store();
        store.initialize(&[]).unwrap();
        append_completed_turns(&store, 0, 1, false);
        let cut = store.observation_read_cut().unwrap();
        let mut mounted = {
            let mut connection = store.lock().unwrap();
            let transaction = connection.transaction().unwrap();
            let proof = crate::sqlite::observation::ValidatedCut::new(
                &transaction,
                store.conversation_id(),
                &cut,
            )
            .unwrap();
            mount(&proof).unwrap()
        };
        assert_eq!(mounted.statistics().turns, 1);
        append_completed_turns(&store, 1, 1, true);
        for event in store.read_events(None, 128).unwrap().events {
            if event.sequence > cut.read.journal {
                assert!(mounted.push(&event).unwrap());
                assert_eq!(
                    mounted.statistics(),
                    store
                        .observation_agent_statistics(event.sequence)
                        .unwrap()
                        .statistics
                );
            }
        }
        assert_eq!(mounted.statistics().turns, 2);
    }

    #[test]
    fn committed_prefixes_match_reference_across_cancel_and_retry() {
        let mut mounted = MountedStatistics::default();
        let mut history = Vec::new();
        let conversation = ConversationId::generate();
        let start = |call: &str| RuntimeEvent::ToolExecutionStarted {
            tool_call_id: ToolCallId::new(call),
            tool_id: ToolId::new("read"),
        };
        let fail = |call: &str| RuntimeEvent::ToolExecutionFailed {
            tool_call_id: ToolCallId::new(call),
            tool_id: ToolId::new("read"),
            error: String::new(),
        };
        for aborted in [true, false] {
            let attempt_id = AttemptId::new(if aborted { "first" } else { "retry" });
            let identity = RequestIdentity {
                attempt_id: attempt_id.clone(),
                turn: TurnId::new("1"),
                retry_number: 0,
            };
            for event in [
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt_id.clone(),
                },
                RuntimeEvent::TurnStarted,
                RuntimeEvent::ModelRequestCompleted {
                    request_id: identity.request_id(),
                    owner: ModelRequestOwner::Agent { identity },
                    usage: Some(ModelUsage {
                        input_tokens: Some(2),
                        output_tokens: Some(3),
                        total_tokens: Some(5),
                        details: None,
                    }),
                    generation: None,
                    finish_reason: ModelFinishReason::Stop,
                },
                start("a"),
                start("b"),
                fail("b"),
                fail("a"),
                fail("a"),
                RuntimeEvent::AssistantMessageCommitted {
                    aborted,
                    message_id: MessageId::new("msg"),
                },
                if aborted {
                    RuntimeEvent::AttemptCancelled {
                        attempt_id: attempt_id.clone(),
                        reason: CancellationReason::UserRequested,
                    }
                } else {
                    RuntimeEvent::AttemptCompleted {
                        attempt_id: attempt_id.clone(),
                        finish_reason: ModelFinishReason::Stop,
                    }
                },
            ] {
                let mut entry = envelope(&conversation, "evt", Some(attempt_id.clone()), event);
                entry.sequence = u64::try_from(history.len()).unwrap() + 1;
                entry.timestamp +=
                    chrono::Duration::milliseconds(i64::try_from(entry.sequence).unwrap());
                assert!(mounted.push(&entry).unwrap());
                history.push(entry);
                assert_eq!(
                    mounted.statistics(),
                    StatisticsFold::reference_events(&history).statistics
                );
            }
        }
        assert!(mounted.active.is_none());
        assert_eq!(mounted.statistics().completed_responses, 1);
        assert_eq!(mounted.statistics().timing.unwrap().tool_ms, Some(8));
    }

    #[test]
    fn missing_start_or_nonconsecutive_entry_requires_reseed() {
        let mut mounted = MountedStatistics::default();
        let mut event = envelope(
            &ConversationId::generate(),
            "evt",
            Some(AttemptId::new("a")),
            RuntimeEvent::TurnStarted,
        );
        event.sequence = 1;
        assert!(!mounted.push(&event).unwrap());
        event.sequence = 2;
        event.event = RuntimeEvent::AttemptStarted {
            attempt_id: AttemptId::new("a"),
        };
        assert!(!mounted.push(&event).unwrap());
        assert_eq!(mounted.statistics().turns, 0);
        event.sequence = 1;
        assert!(mounted.push(&event).unwrap());
        event.sequence = 2;
        event.event = RuntimeEvent::ToolExecutionStarted {
            tool_call_id: ToolCallId::new("a".repeat(513)),
            tool_id: ToolId::new("read"),
        };
        assert!(!mounted.push(&event).unwrap());
    }
}

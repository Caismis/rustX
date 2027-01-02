use super::{
    canonical_observation_batch, ledger, process_death, storage, tools, validate_store_commit,
};
use crate::sqlite::journal::{Append, JournalTail};
use crate::sqlite::observation_receipt;
use crate::sqlite::{WriteTx, work};
use crate::{Session, StoreError, ToolRound, TranscriptCommitReceipt, hooks::ToolBatchHooks};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope, ToolObservationOccurrence};
use rustx_identity::{EventId, TurnId};
use rustx_transcript::message::types::MessageBlock;
use rustx_transcript::tools::types::ToolExecutionResult;
use std::sync::Arc;

type Published = (Vec<RuntimeEventEnvelope>, Vec<TranscriptCommitReceipt>);

enum Batch {
    Live(ToolRound),
    Existing(Vec<MessageBlock>, Vec<RuntimeEventEnvelope>),
}

struct Boundary {
    assistant: rustx_identity::MessageId,
    store: Option<crate::CodeModeStoreCommit>,
    turn_completed: RuntimeEventEnvelope,
    next_turn: Option<RuntimeEventEnvelope>,
}

struct ResultEntry {
    event: RuntimeEventEnvelope,
    owner: Option<tools::BoundTool>,
}

struct Prepared {
    messages: Vec<MessageBlock>,
    results: Vec<ResultEntry>,
    boundary: Option<Boundary>,
    completions: Vec<RuntimeEventEnvelope>,
}

struct Completion {
    events: Vec<RuntimeEventEnvelope>,
    occurrence: ToolObservationOccurrence,
}

impl crate::ToolOrder {
    fn envelope(
        &self,
        timestamp: chrono::DateTime<chrono::Utc>,
        event: RuntimeEvent,
    ) -> RuntimeEventEnvelope {
        RuntimeEventEnvelope {
            event_id: EventId::new(""),
            sequence: 0,
            conversation_id: self.conversation.clone(),
            attempt_id: Some(self.attempt.clone()),
            turn_id: Some(self.turn.clone()),
            tool_occurrence: None,
            observation: None,
            timestamp,
            event,
        }
    }

    fn completion(
        &self,
        index: usize,
        facts: Vec<RuntimeEvent>,
        result: Arc<ToolExecutionResult>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<Completion, StoreError> {
        let call = self
            .calls
            .get(index)
            .ok_or_else(|| StoreError::InvalidReference("unknown tool slot".into()))?;
        let mut events = Vec::with_capacity(facts.len() + 1);
        for fact in facts {
            if !matches!(&fact,
                RuntimeEvent::ToolExecutionProgress { tool_call_id, tool_id, execution_id: None, .. }
                | RuntimeEvent::ToolExecutionDeadlineFired { tool_call_id, tool_id, .. }
                | RuntimeEvent::ToolExecutionCancellationRequested { tool_call_id, tool_id, .. }
                | RuntimeEvent::ToolExecutionSettlementObserved { tool_call_id, tool_id, .. }
                | RuntimeEvent::ToolExecutionSettlementControlFailed { tool_call_id, tool_id, .. }
                if *tool_call_id == call.id && *tool_id == call.tool)
            {
                return Err(StoreError::InvalidReference(
                    "tool completion facts belong to a different executor".into(),
                ));
            }
            events.push(self.envelope(now, fact));
        }
        events.push(self.envelope(
            now,
            RuntimeEvent::ToolExecutionCompleted {
                tool_call_id: call.id.clone(),
                tool_id: call.tool.clone(),
                result,
            },
        ));
        Ok(Completion {
            events,
            occurrence: self.coordinate(index),
        })
    }
}

impl Session {
    /// Commits a completed executor while sibling calls are still outstanding.
    pub fn complete_sibling(
        &self,
        order: &mut crate::ToolOrder,
        index: usize,
        facts: Vec<RuntimeEvent>,
        result: Arc<ToolExecutionResult>,
    ) -> Result<Vec<RuntimeEventEnvelope>, StoreError> {
        let completion = order.completion(index, facts, result.clone(), chrono::Utc::now())?;
        if order.calls[index].published.is_some() {
            return Err(StoreError::TerminalViolation(
                "tool executor already settled".into(),
            ));
        }
        let assistant = order.occurrence(index).assistant_message_id.clone();
        let store = self.clone();
        let (position, persisted) = self.write_batch(move |transaction| {
            let mut tail = crate::sqlite::journal::read_tail(transaction, &store.conversation_id)?;
            let mut persisted = Vec::new();
            let last = store.persist_tool_completion(
                transaction,
                &mut tail,
                completion,
                Some(&assistant),
                &mut persisted,
            )?;
            observation_receipt::tool_commit(transaction, &mut persisted, last, None);
            Ok((tail.next_position - 1, persisted))
        })?;
        order.calls[index].published = Some(crate::work::PublishedResult {
            position: Some(position),
            result,
        });
        for event in &persisted {
            process_death::reach_event("after:event", &event.event);
        }
        Ok(persisted)
    }

    pub fn settle_tools(
        &self,
        round: ToolRound,
        hooks: ToolBatchHooks,
    ) -> Result<Published, StoreError> {
        self.publish_batch(Batch::Live(round), hooks, None)
    }

    pub(crate) fn retire_tools(
        &self,
        order: crate::ToolOrder,
        outputs: Vec<crate::ToolOutput>,
        terminal: RuntimeEventEnvelope,
    ) -> Result<(), StoreError> {
        let round = ToolRound {
            order,
            outputs,
            code_mode_store: None,
            advance: false,
        };
        self.publish_batch(Batch::Live(round), ToolBatchHooks::None, Some(terminal))?;
        Ok(())
    }

    pub(crate) fn append_tool_messages(
        &self,
        messages: &[MessageBlock],
        events: &[RuntimeEventEnvelope],
        hooks: ToolBatchHooks,
    ) -> Result<Published, StoreError> {
        if messages.len() != events.len() {
            return Err(storage("canonical event batch lengths differ"));
        }
        self.publish_batch(
            Batch::Existing(messages.to_vec(), events.to_vec()),
            hooks,
            None,
        )
    }

    fn prepare_tools(
        &self,
        db: &WriteTx<'_, '_>,
        tail: &mut JournalTail,
        batch: Batch,
    ) -> Result<Prepared, StoreError> {
        let round = match batch {
            Batch::Live(round) => round,
            Batch::Existing(messages, events) => {
                let results = events
                    .into_iter()
                    .map(|event| ResultEntry { event, owner: None })
                    .collect();
                return Ok(Prepared {
                    messages,
                    results,
                    boundary: None,
                    completions: Vec::new(),
                });
            }
        };
        let order = round.order;
        if round.outputs.len() != order.call_count() {
            return Err(StoreError::InvalidReference("incomplete Tool batch".into()));
        }
        let now = chrono::Utc::now();
        let envelope = |event| order.envelope(now, event);
        let mut messages = Vec::with_capacity(order.call_count());
        let mut results = Vec::with_capacity(order.call_count());
        let mut completions = Vec::new();
        for (index, output) in round.outputs.into_iter().enumerate() {
            let tool = output.message;
            let mut owner = order.bind(index, &tool)?;
            if let Some(known) = &order.calls[index].published {
                if known.result != tool.result
                    || output.completion.is_some_and(|facts| !facts.is_empty())
                {
                    return Err(StoreError::InvalidReference(
                        "changed published tool outcome".into(),
                    ));
                }
                owner.result = known
                    .position
                    .map(|position| tools::ExecutionResultReference::new(position, &tool.result))
                    .transpose()?;
            } else if let Some(facts) = output.completion {
                let completion = order.completion(index, facts, tool.result.clone(), now)?;
                self.persist_tool_completion(db, tail, completion, None, &mut completions)?;
                owner.result = Some(tools::ExecutionResultReference::new(
                    tail.next_position - 1,
                    &tool.result,
                )?);
            }
            results.push(ResultEntry {
                event: envelope(RuntimeEvent::ToolMessageCommitted {
                    message_id: tool.id.clone(),
                    tool_call_id: tool.tool_call_id.clone(),
                }),
                owner: Some(owner),
            });
            messages.push(MessageBlock::Tool(tool));
        }
        if let Some(update) = &round.code_mode_store {
            validate_store_commit(db, &messages, update)?;
        }
        let next_turn = if round.advance {
            let next = order
                .turn
                .as_str()
                .parse::<u32>()
                .ok()
                .and_then(|turn| turn.checked_add(1))
                .ok_or(StoreError::SequenceExhausted)?;
            Some(RuntimeEventEnvelope {
                turn_id: Some(TurnId::new(next.to_string())),
                ..envelope(RuntimeEvent::TurnStarted)
            })
        } else {
            None
        };
        let boundary = Some(Boundary {
            assistant: order.occurrence(0).assistant_message_id.clone(),
            store: round.code_mode_store,
            turn_completed: envelope(RuntimeEvent::TurnCompleted),
            next_turn,
        });
        Ok(Prepared {
            messages,
            results,
            boundary,
            completions,
        })
    }

    fn stage_result(
        &self,
        transaction: &WriteTx<'_, '_>,
        tail: &mut JournalTail,
        message: &MessageBlock,
        result: ResultEntry,
        update: Option<&crate::CodeModeStoreCommit>,
        following: usize,
    ) -> Result<
        (
            ledger::WrittenMessage,
            crate::sqlite::journal::PersistedEvent,
        ),
        StoreError,
    > {
        ledger::append_with(
            tail,
            transaction,
            &self.conversation_id,
            message,
            ledger::Origin::Tool {
                owner: result.owner.as_ref(),
                store: update.and_then(|update| match message {
                    MessageBlock::Tool(tool) if tool.occurrence == update.owner => {
                        Some(&update.snapshot)
                    }
                    _ => None,
                }),
                following,
            },
            |tail, entry| {
                #[cfg(any(test, feature = "test-hooks"))]
                if Self::consume(&self.fail_event_remaining) {
                    return Err(storage(
                        "fault injected: canonical batch event journal commit",
                    ));
                }
                tail.stage(self, transaction, result.event, Append::Message(entry))
            },
        )
    }

    fn publish_batch(
        &self,
        batch: Batch,
        hooks: ToolBatchHooks,
        terminal: Option<RuntimeEventEnvelope>,
    ) -> Result<Published, StoreError> {
        let store = self.clone();
        let (persisted, receipts) = self.write_batch(move |transaction| {
            let mut tail = crate::sqlite::journal::read_tail(transaction, &store.conversation_id)?;
            let mut script_receipt = None;
            let Prepared {
                messages,
                results,
                boundary,
                completions: mut persisted,
            } = store.prepare_tools(transaction, &mut tail, batch)?;
            let update = boundary.as_ref().and_then(|round| round.store.as_ref());
            let mut receipts = Vec::with_capacity(messages.len());
            persisted.reserve(results.len());
            let mut last_witness = None;
            for (message, result) in messages.iter().zip(results) {
                let (cursor, fact) = store.stage_result(
                    transaction,
                    &mut tail,
                    message,
                    result,
                    update,
                    messages.len() - receipts.len() - 1,
                )?;
                if let Some(binding) = work::release_call(transaction, &fact.event, Some(message))?
                {
                    script_receipt = Some(binding);
                }
                receipts.push(cursor);
                last_witness = fact.witness;
                persisted.push(fact.event);
            }
            let hooks_append = match &hooks {
                ToolBatchHooks::Live {
                    pre,
                    observations,
                    gates,
                    cancelled,
                    ..
                } => pre.is_some() || !gates.is_empty() || (*cancelled && observations.is_some()),
                ToolBatchHooks::Repair(_) => true,
                ToolBatchHooks::None => false,
            };
            if boundary.is_none() || hooks_append {
                work::entries(transaction, &tail)?;
            }
            store.hook_journal().commit_batch(
                transaction,
                &messages,
                &hooks,
                &store.conn.hook_clock,
            )?;
            if hooks_append {
                tail = crate::sqlite::journal::read_tail(transaction, &store.conversation_id)?;
            }
            if let Some(round) = &boundary {
                for event in std::iter::once(&round.turn_completed).chain(round.next_turn.iter()) {
                    process_death::reach_event("before:event", &event.event);
                    let entry = tail.stage(&store, transaction, event.clone(), Append::Batched)?;
                    last_witness = entry.witness;
                    persisted.push(entry.event);
                }
                work::finish_tools(
                    transaction,
                    &tail,
                    &round.turn_completed,
                    &round.assistant,
                    round.next_turn.is_some(),
                    script_receipt.as_ref(),
                )?;
            }
            if let Some(terminal) = terminal {
                process_death::reach_event("before:event", &terminal.event);
                let entry = crate::sqlite::journal::persist_event_tx_deferred(
                    &store.conn,
                    transaction,
                    &store.conversation_id,
                    terminal,
                )?;
                last_witness = entry.witness;
                persisted.push(entry.event);
                tail = crate::sqlite::journal::read_tail(transaction, &store.conversation_id)?;
            }
            let receipts = canonical_observation_batch(transaction, &store, &tail, receipts)?;
            if let Some(canonical) = receipts.first().and_then(|r| r.observation.clone()) {
                observation_receipt::tool_commit(
                    transaction,
                    &mut persisted,
                    last_witness,
                    Some(canonical),
                );
            }
            process_death::reach("before:append_canonical_batch");
            Ok((persisted, receipts))
        })?;
        process_death::reach("after:append_canonical_batch");
        for event in &persisted {
            process_death::reach_event("after:event", &event.event);
        }
        Ok((persisted, receipts))
    }
}
impl Session {
    fn persist_tool_completion(
        &self,
        transaction: &WriteTx<'_, '_>,
        tail: &mut JournalTail,
        completion: Completion,
        sibling: Option<&rustx_identity::MessageId>,
        events: &mut Vec<RuntimeEventEnvelope>,
    ) -> Result<Option<crate::observation::ObservationEventWitness>, StoreError> {
        let mut last = None;
        for event in completion.events {
            process_death::reach_event("before:event", &event.event);
            let append = Append::Finishing(&completion.occurrence, sibling);
            let entry = if sibling.is_some()
                && matches!(event.event, RuntimeEvent::ToolExecutionCompleted { .. })
            {
                tail.batched(self, transaction, event, append)?
            } else {
                tail.stage(self, transaction, event, append)?
            };
            last = entry.witness;
            events.push(entry.event);
        }
        Ok(last)
    }
}

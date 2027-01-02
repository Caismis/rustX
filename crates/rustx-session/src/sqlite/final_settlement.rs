//! Native final-output transaction parts. The caller owns COMMIT and publication.
#[cfg(any(test, feature = "test-hooks"))]
use super::AdmissionFaultOperation;
use super::{
    Arc, InboundSequence, MessageBlock, PublicationFrame, PublicationStreamStart,
    RuntimeEventEnvelope, Session, StoreError, TranscriptCommitReceipt, content,
    observation_receipt, params, seq_to_i64, storage,
};
use crate::TextOutcome;
use crate::sqlite::canonical::canonical_observation_batch;
use crate::sqlite::canonical::canonical_observation_receipt;
use crate::sqlite::inbox::{load_pending_until, queued};
use crate::sqlite::journal::{Append, read_tail};
use crate::sqlite::publication::{chunks, validate_canonical_publication_event};
use crate::sqlite::statements::FixedStatements;
use rustx_events::types::EphemeralObservation;
use rustx_transcript::message::types::InboundKind;
impl Session {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn accept_assistant<'a>(
        &self,
        tail: &mut super::journal::JournalTail,
        transaction: &super::WriteTx<'_, '_>,
        start: &PublicationStreamStart,
        message: &MessageBlock,
        event: RuntimeEventEnvelope,
        frames: impl Iterator<Item = &'a PublicationFrame>,
        checkpointed: bool,
    ) -> Result<
        (
            super::journal::PersistedEvent,
            super::canonical::ledger::WrittenMessage,
        ),
        StoreError,
    > {
        validate_canonical_publication_event(&self.conversation_id, start, message, &event)?;
        let mut arguments = if matches!(message, MessageBlock::Assistant(m) if m.content.iter().any(|b|matches!(b,rustx_transcript::message::types::AssistantContentBlock::ToolCall(_))))
        {
            content::publication_arguments(frames)
        } else {
            std::collections::BTreeMap::new()
        };
        if let MessageBlock::Assistant(assistant) = message {
            arguments.retain(|block, raw| {
                matches!(
                    assistant.content.get(*block as usize),
                    Some(rustx_transcript::message::types::AssistantContentBlock::ToolCall(call))
                        if call.arguments_error.is_none()
                            && serde_json::from_str::<serde_json::Value>(raw).ok().as_ref()
                                == Some(&call.arguments)
                )
            });
        }
        let (written, persisted) = crate::sqlite::canonical::ledger::append_with(
            tail,
            transaction,
            &self.conversation_id,
            message,
            super::canonical::ledger::Origin::Generation {
                request: &start.request_id,
                arguments: &arguments,
            },
            |tail, entry| {
                #[cfg(any(test, feature = "test-hooks"))]
                if Self::consume(&self.fail_event_remaining) {
                    return Err(storage("fault injected: canonical publication commit"));
                }
                tail.stage(
                    self,
                    transaction,
                    event,
                    super::journal::Append::Message(entry),
                )
            },
        )?;
        written.cursor.ok_or_else(|| {
            StoreError::InvalidReference(
                "canonical publication must receive a transcript cursor".into(),
            )
        })?;
        if checkpointed {
            chunks::clear(transaction, &start.stream_id)?;
        }
        Ok((persisted, written))
    }

    pub(super) fn adopt_pending_tx(
        &self,
        transaction: &crate::sqlite::WriteTx<'_, '_>,
        watermark: InboundSequence,
        attempt_id: Option<rustx_identity::AttemptId>,
        at_request_start: bool,
    ) -> Result<(crate::AdoptedBatch, super::journal::JournalTail), StoreError> {
        let (adopted, tail) =
            self.stage_pending(transaction, watermark, attempt_id, at_request_start)?;
        super::work::adopt(transaction, &tail, &adopted)?;
        Ok((adopted, tail))
    }

    pub(super) fn stage_pending(
        &self,
        transaction: &crate::sqlite::WriteTx<'_, '_>,
        watermark: InboundSequence,
        attempt_id: Option<rustx_identity::AttemptId>,
        at_request_start: bool,
    ) -> Result<(crate::AdoptedBatch, super::journal::JournalTail), StoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        if let Some(probe) = self
            .pending_adoption_transaction_probe
            .lock()
            .unwrap()
            .take()
        {
            probe();
        }

        let mut items = load_pending_until(transaction, watermark)?;
        let context_only = items
            .iter()
            .all(|item| matches!(item.message.kind, InboundKind::Context(_)));
        let mut shortened = if at_request_start || !context_only {
            crate::inbox::select_lane(&mut items, attempt_id.is_some())
        } else {
            Vec::new()
        };
        if !at_request_start
            && items.iter().any(|item| {
                item.delivery.is_some() && item.message.kind != InboundKind::QueuedMessage
            })
        {
            items.clear();
            shortened.clear();
        }
        let tail = read_tail(transaction, &self.conversation_id)?;
        self.stage_selected(transaction, tail, watermark, attempt_id, items, shortened)
    }

    pub(super) fn stage_selected(
        &self,
        transaction: &crate::sqlite::WriteTx<'_, '_>,
        mut tail: super::journal::JournalTail,
        watermark: InboundSequence,
        attempt_id: Option<rustx_identity::AttemptId>,
        items: Vec<crate::PendingInboundItem>,
        shortened: Vec<(InboundSequence, String)>,
    ) -> Result<(crate::AdoptedBatch, super::journal::JournalTail), StoreError> {
        if tail.has_stop
            && let Some(attempt) = &attempt_id
            && items.iter().any(|item| {
                item.message.source == rustx_transcript::message::types::UserSource::Human
            })
        {
            self.hook_journal().retire_stop(
                transaction,
                attempt,
                rustx_transcript::hooks::HookDisposition::DisplacedBySteering,
                false,
            )?;
            tail = read_tail(transaction, &self.conversation_id)?;
        }
        let mut adopted_count = 0;
        for item in &items {
            let adopt = if item.message.source
                == rustx_transcript::message::types::UserSource::Fleet
            {
                concat!("UPDATE submissions SET status='adopted', record=json_object('id',record->>'$.id','intent',record->>'$.intent','fleet_verified',1)
                         WHERE ", queued!(), " AND inbound_sequence=?1 AND record->>'$.fleet_verified'=1")
            } else if matches!(
                item.message.source,
                rustx_transcript::message::types::UserSource::Session { .. }
            ) {
                concat!("UPDATE submissions SET status='adopted', record=json_object('id',record->>'$.id','intent',record->>'$.kind')
                         WHERE ", queued!(), " AND inbound_sequence=?1 AND correlation GLOB 'peer:*'")
            } else if item
                .correlation
                .as_deref()
                .is_some_and(|key| key.starts_with("scheduler:"))
            {
                // Only native scheduler receipts track the closing attempt. Other runtime
                // producers can use the same queued delivery without a scheduler identity.
                concat!("UPDATE submissions SET status='adopted', record=json_object(
                        'id',record->>'$.id','intent',record->>'$.intent',
                        'after_start',(SELECT last_closed_start FROM conversations WHERE id=rustx_conversation_row()))
                        WHERE ", queued!(), " AND inbound_sequence=?1 AND correlation GLOB 'scheduler:*'")
            } else if item.revision > 0 && item.correlation.is_some() {
                concat!(
                    "UPDATE submissions SET status='adopted', record=json_object(
                         'id',record->>'$.id','intent',json_extract(record,'$.intent'),
                         'original_text_digest',record->>'$.original_text_digest')
                         WHERE ",
                    queued!(),
                    " AND inbound_sequence=?1"
                )
            } else {
                concat!("UPDATE submissions SET status='adopted', record=json_object('id',json_extract(record,'$.id'),'intent',json_extract(record,'$.intent'))
                         WHERE ", queued!(), " AND inbound_sequence=?1")
            };
            adopted_count += transaction
                .execute_cached(adopt, params![seq_to_i64(item.sequence.get())?])
                .map_err(|error| crate::sqlite::sqlite_error(&error, "adopt inbound submission"))?;
        }
        for (sequence, digest) in shortened {
            transaction
                .execute_cached(
                    "UPDATE submissions SET record=json_set(record,'$.original_text_digest',?1)
                 WHERE conversation_id=rustx_conversation_row() AND channel='inbound'
                 AND inbound_sequence=?2 AND status='adopted'",
                    params![digest, seq_to_i64(sequence.get())?],
                )
                .map_err(|error| {
                    crate::sqlite::sqlite_error(&error, "retain Job receipt identity")
                })?;
        }
        if adopted_count != items.len() {
            return Err(StoreError::InvalidReference(
                "pending adoption updated a different set of rows".into(),
            ));
        }
        if attempt_id.is_none()
            && items.iter().any(|item| {
                crate::inbox::is_job(item) && item.message.kind == InboundKind::QueuedMessage
            })
        {
            super::inbox::record_job_wake(transaction)?;
        }
        self.stage_inbound(transaction, tail, watermark, attempt_id, items, None)
    }

    pub(super) fn stage_inbound(
        &self,
        transaction: &crate::sqlite::WriteTx<'_, '_>,
        mut tail: super::journal::JournalTail,
        watermark: InboundSequence,
        attempt_id: Option<rustx_identity::AttemptId>,
        mut items: Vec<crate::PendingInboundItem>,
        submitted: Option<u64>,
    ) -> Result<(crate::AdoptedBatch, super::journal::JournalTail), StoreError> {
        let mut messages = Vec::with_capacity(items.len());
        for item in &mut items {
            let block = crate::canonical_block(item.message.clone());
            let expected_visible = !matches!(
                item.message.kind,
                rustx_transcript::message::types::InboundKind::Context(_)
            );
            let written = super::canonical::ledger::append(
                &mut tail,
                transaction,
                &self.conversation_id,
                &block,
                super::canonical::ledger::Origin::Inbound(item),
            )?;
            let cursor = written.cursor;
            messages.push(written);
            if cursor.is_some() != expected_visible {
                return Err(StoreError::InvalidReference(format!(
                    "adopted inbound {} transcript visibility mismatch: {:?}",
                    item.message_id, cursor
                )));
            }
            item.transcript_cursor = cursor;
        }
        let mut adoption = None;
        if !items.is_empty() {
            let fact = crate::inbox::inbound_adoption_event(
                &self.conversation_id,
                attempt_id,
                items.iter().map(|item| item.message_id.clone()).collect(),
            );
            let prompt = messages.iter().zip(&items).find_map(|(written, item)| {
                (written.opening.as_ref()?.is_some()
                    && matches!(
                        item.message.source,
                        rustx_transcript::message::types::UserSource::Human
                            | rustx_transcript::message::types::UserSource::Agent { .. }
                    ))
                .then_some(written.position)
            });
            let committed = tail.stage(
                self,
                transaction,
                fact,
                Append::Adoption { prompt, submitted },
            )?;
            transaction.depends_on(
                committed.event.sequence,
                messages.last().expect("adopted batch").position,
            );
            adoption = Some(committed);
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if self.consume_admission_fault(AdmissionFaultOperation::AdoptPendingBatch)
            || Self::consume(&self.fail_adopt_remaining)
        {
            return Err(storage("fault injected: adopt commit"));
        }
        let canonical_receipts = canonical_observation_batch(transaction, self, &tail, messages)?;
        let adoption = adoption.map(|mut committed| {
            committed.event.observation = canonical_receipts
                .first()
                .and_then(|receipt| {
                    observation_receipt::canonical(
                        transaction,
                        &committed.event,
                        committed.witness,
                        receipt.observation.clone(),
                    )
                })
                .map(EphemeralObservation::new);
            committed.event
        });
        let pending_observation = if transaction.observed {
            self.adoption_receipt(transaction, &canonical_receipts, watermark, items.len())?
        } else {
            None
        };
        Ok((
            crate::AdoptedBatch {
                pending_observation,
                canonical_receipts,
                items,
                adoption,
            },
            tail,
        ))
    }
    fn adoption_receipt(
        &self,
        transaction: &crate::sqlite::WriteTx<'_, '_>,
        canonical_receipts: &[TranscriptCommitReceipt],
        watermark: InboundSequence,
        count: usize,
    ) -> Result<Option<Arc<crate::PendingObservationReceipt>>, StoreError> {
        let empty_cut;
        let read_cut = if let Some(receipt) = canonical_receipts.first() {
            let batch = receipt.observation.as_ref().expect("observed adoption");
            &batch.read_cut.read
        } else {
            empty_cut = super::reading::cut(transaction, &self.conversation_id)?;
            &empty_cut
        };
        Ok(observation_receipt::pending(
            transaction,
            read_cut,
            None,
            None,
            Some((watermark.get(), count as u64)),
        ))
    }
}

impl Session {
    fn text_steering(
        &self,
        transaction: &crate::sqlite::WriteTx<'_, '_>,
        tail: &super::journal::JournalTail,
        stopping: bool,
    ) -> Result<Option<crate::PendingBatch>, StoreError> {
        if tail.pending_count == 0 {
            return Ok(None);
        }
        let watermark = InboundSequence::new(tail.received);
        let batch = crate::PendingBatch {
            conversation_id: self.conversation_id.clone(),
            watermark,
            items: load_pending_until(transaction, watermark)?,
        };
        Ok(batch.for_step().filter(|batch| {
            batch.items.iter().any(|item| {
                matches!(
                    item.message.kind,
                    InboundKind::Message | InboundKind::GoalContinuation(_)
                ) && (!stopping
                    || item.message.source == rustx_transcript::message::types::UserSource::Human)
            })
        }))
    }

    #[allow(clippy::too_many_lines)]
    pub fn settle_model_turn(
        &self,
        settlement: crate::ModelTurnSettlement<'_>,
    ) -> Result<crate::CommittedModelTurn, StoreError> {
        use crate::{CommittedModelTurn, CommittedModelTurnBoundary};
        let store = self.clone();
        let start_tools = settlement.start_tools.to_vec();
        let pre = settlement.batch.pre.cloned();
        let post = settlement.batch.post.cloned();
        let malformed_batches = settlement.batch.malformed_batches;
        let stop_hooks = settlement.stop_hooks.cloned();
        let generation = settlement.start;
        let start = generation.clone();
        let frames = settlement.frames.to_vec();
        let assistant = settlement.assistant.clone();
        let provider = settlement.provider;
        let canonical = settlement.canonical;
        let committed = self.write_batch(move |transaction| {
            let settlement = crate::ModelTurnSettlement {
                start_tools: &start_tools,
                batch: crate::work::BatchPolicy {
                    pre: pre.as_ref(),
                    post: post.as_ref(),
                    malformed_batches,
                },
                stop_hooks: stop_hooks.as_ref(),
                start: &start,
                frames: &frames,
                assistant: &assistant,
                provider,
                canonical,
            };
            if settlement.provider.conversation_id != store.conversation_id
                || settlement.provider.attempt_id != Some(settlement.start.attempt_id.clone())
                || settlement.provider.turn_id.as_ref() != Some(&settlement.start.turn_id)
                || !matches!(&settlement.provider.event, super::RuntimeEvent::ModelRequestCompleted { request_id, .. } if request_id == &settlement.start.request_id)
            {
                return Err(StoreError::PublicationViolation(
                    "model completion does not own the stream".into(),
                ));
            }
            let super::RuntimeEvent::ModelRequestCompleted { finish_reason, .. } =
                &settlement.provider.event
            else {
                unreachable!("validated completion")
            };
            let finish_reason = finish_reason.clone();
            let has_tools = matches!(settlement.assistant, MessageBlock::Assistant(message) if message.content.iter().any(|block| matches!(block, rustx_transcript::message::types::AssistantContentBlock::ToolCall(_))));
            if let Some(hooks) = settlement.batch.pre {
                if !has_tools
                    || hooks.phase != rustx_transcript::hooks::HookPhase::PreToolUse
                    || hooks.attempt_id.as_ref() != Some(&settlement.start.attempt_id)
                    || hooks.turn_id.as_ref() != Some(&settlement.start.turn_id)
                {
                    return Err(StoreError::InvalidReference(
                        "pre-tool hooks have a different model turn".into(),
                    ));
                }
                super::hooks::reserve(
                    transaction,
                    hooks,
                    Some(chrono::Utc::now()),
                    &store.conn.hook_clock,
                )?;
            }
            let mut tail = read_tail(transaction,&store.conversation_id)?;
            let mut provider = tail.stage(&store,transaction,settlement.provider,Append::Batched)?;
            super::process_death::reach("during:model_settlement_provider");
            #[cfg(any(test,feature="test-hooks"))]
            if Self::consume(&store.fail_publication_terminal_remaining){
                return Err(storage("fault injected before assistant acceptance"));
            }
            let (mut canonical, written) = {
                let held=store.conn.held_publication.lock().expect("live output");
                let live = held.as_ref().filter(|live| live.matches(settlement.start))
                    .ok_or_else(|| StoreError::PublicationViolation("completion belongs to an inactive request".into()))?;
                super::process_death::reach("during:model_settlement_frames");
                store.accept_assistant(&mut tail,transaction,settlement.start,settlement.assistant,settlement.canonical,
                    live.frames().chain(settlement.frames),live.checkpointed())?
            };
            super::process_death::reach("during:model_settlement_canonical");
            // Freeze the assistant at the last event in this batch, unless
            // adoption writes another canonical interval after the assistant.
            let ledger_position = written.position;
            let assistant_receipt = |tail:&super::journal::JournalTail| canonical_observation_receipt(transaction,&store,tail,written);
            let canonical_receipt;
            let mut turn_witness = None;
            let mut terminal_witness = None;
            let mut boundary = if has_tools {
                canonical_receipt = assistant_receipt(&tail)?;
                None
            } else {
                let steering = store.text_steering(transaction, &tail, settlement.stop_hooks.is_some())?;
                let event = |turn_id, event| RuntimeEventEnvelope {
                    event_id: rustx_identity::EventId::new(""),
                    sequence: 0,
                    conversation_id: store.conversation_id.clone(),
                    attempt_id: Some(settlement.start.attempt_id.clone()),
                    turn_id,
                    timestamp: canonical.event.timestamp,
                    observation: None,
                    tool_occurrence: None,
                    event,
                };
                let turn = tail.stage(
                    &store, transaction,
                    event(Some(settlement.start.turn_id.clone()), super::RuntimeEvent::TurnCompleted),
                    Append::Batched,
                )?;
                turn_witness = turn.witness;
                if steering.is_some() || settlement.stop_hooks.is_some() || tail.has_stop {
                    let next=if steering.is_some(){crate::work::Step::Begin{adoptions:Vec::new()}}else{crate::work::Step::Complete};
                    super::work::model_text(transaction,&tail,settlement.start,Some(&next))?;
                }
                let next = if let Some(batch) = steering {
                    canonical_receipt = assistant_receipt(&tail)?;
                    if batch.requires_request_commit() {
                        TextOutcome::Staged(batch)
                    } else {
                        let (adopted, next_tail) = store.stage_selected(
                            transaction, tail, batch.watermark, Some(settlement.start.attempt_id.clone()), batch.items, Vec::new(),
                        )?;
                        tail = next_tail;
                        super::work::adopt(transaction,&tail,&adopted)?;
                        TextOutcome::Adopted(Box::new(adopted))
                    }
                } else if let Some(plan) = settlement.stop_hooks {
                    if plan.phase != rustx_transcript::hooks::HookPhase::Stop
                        || plan.attempt_id.as_ref() != Some(&settlement.start.attempt_id)
                        || plan.turn_id.as_ref() != Some(&settlement.start.turn_id)
                    {
                        return Err(StoreError::InvalidReference("Stop plan belongs to a different completed turn".into()));
                    }
                    super::hooks::reserve(transaction, plan, Some(chrono::Utc::now()), &store.conn.hook_clock)?;
                    if tail.has_stop {
                        return Err(storage("stop continuation already reserved or spent"));
                    }
                    let stop = rustx_transcript::hooks::StopBoundary {
                        attempt_id: settlement.start.attempt_id.clone(),
                        turn_id: settlement.start.turn_id.clone(),
                        key: plan.key.clone(),
                        finish_reason,
                        state: rustx_transcript::hooks::StopBoundaryState::PendingHooks,
                    };
                    store.hook_journal().stop_transition(transaction, &settlement.start.attempt_id, Some(stop.clone()))?;
                    canonical_receipt = assistant_receipt(&tail)?;
                    TextOutcome::Stop(stop)
                } else {
                    #[cfg(any(test, feature = "test-hooks"))]
                    {
                        store.terminal_event_attempts.fetch_add(1, super::Ordering::SeqCst);
                        if Self::consume(&store.fail_terminal_event_remaining) {
                            return Err(storage("fault injected: final model terminal commit"));
                        }
                    }
                    if tail.pending_count != 0 && super::inbox::append_unconsumed_results_to_queue(transaction)? {
                        tail.mutation+=1;
                    }
                    let retired=tail.has_stop;
                    if retired {
                        store.hook_journal().retire_stop(
                            transaction, &settlement.start.attempt_id,
                            rustx_transcript::hooks::HookDisposition::Applied, true,
                        )?;
                        tail = read_tail(transaction, &store.conversation_id)?;
                    }
                    let event=event(None,super::RuntimeEvent::AttemptCompleted{
                            attempt_id:settlement.start.attempt_id.clone(),finish_reason,
                        });
                    let append=Append::Batched;
                    let terminal=if retired {
                        tail.batched(&store,transaction,event,append)?
                    }else{
                        let terminal=tail.stage(&store,transaction,event,append)?;
                        super::work::model_text(transaction,&tail,settlement.start,None)?;
                        terminal
                    };
                    terminal_witness = terminal.witness;
                    canonical_receipt = assistant_receipt(&tail)?;
                    TextOutcome::Complete(Box::new(terminal.event))
                };
                Some(CommittedModelTurnBoundary { turn_completed: turn.event, next })
            };
            if transaction.observed {
            install_model_settlement_observation(
                transaction,
                &mut provider,
                &mut canonical,
                &canonical_receipt,
                boundary.as_mut(),
                turn_witness.as_ref(),
                terminal_witness.as_ref(),
            );
            }
            let outcome = if let Some(boundary) = boundary {
                crate::TurnOutcome::Text(Box::new(boundary))
            } else {
                let MessageBlock::Assistant(assistant) = settlement.assistant else {
                    return Err(storage("expected an assistant with tools"));
                };
                let order=crate::ToolOrder::issue(
                    &store.conversation_id, &start.attempt_id, &start.turn_id, ledger_position, assistant,
                )?;
                let mut intents=Vec::with_capacity(order.call_count()+settlement.start_tools.len());
                let mut starts=settlement.start_tools.iter().peekable();
                for (index,call) in order.calls.iter().enumerate() {
                    let occurrence = Some(order.coordinate(index));
                    let requested = super::RuntimeEvent::ToolCallRequested {
                        tool_call_id:call.id.clone(),tool_id:call.tool.clone(),
                    };
                    super::process_death::reach_event("before:event",&requested);
                    intents.push(tail.tool(transaction,&canonical.event,requested,occurrence.clone(),None)?);
                    if let Some(start)=starts.next_if(|start|start.id==call.id) {
                        let started=super::RuntimeEvent::ToolExecutionStarted {
                            tool_call_id:call.id.clone(),tool_id:call.tool.clone(),
                        };
                        super::process_death::reach_event("before:event",&started);
                        intents.push(tail.tool(transaction,&canonical.event,started,occurrence,start.resume.as_deref())?);
                    }
                }
                if starts.next().is_some(){return Err(storage("unmatched authorized call"))}
                super::work::model_tools(transaction,&tail,settlement.start,settlement.batch)?;
                crate::TurnOutcome::Tools { order, intents }
            };
            super::process_death::reach("before:settle_model_turn");
            Ok(CommittedModelTurn {
                outcome,
                provider: provider.event,
                canonical: canonical.event,
                canonical_receipt,
            })
        })?;
        self.close_output(generation);
        super::process_death::reach("after:settle_model_turn");
        if let crate::TurnOutcome::Tools { intents, .. } = &committed.outcome {
            for event in intents {
                super::process_death::reach_event("after:event", &event.event);
            }
        }
        Ok(committed)
    }
}

fn install_model_settlement_observation(
    connection: &super::Connection,
    provider: &mut super::journal::PersistedEvent,
    canonical: &mut super::journal::PersistedEvent,
    canonical_receipt: &TranscriptCommitReceipt,
    mut boundary: Option<&mut crate::CommittedModelTurnBoundary>,
    turn_witness: Option<&crate::observation::ObservationEventWitness>,
    terminal_witness: Option<&crate::observation::ObservationEventWitness>,
) {
    use observation_receipt::ModelTurnBoundaryEvents;
    let assistant = canonical_receipt
        .observation
        .as_ref()
        .expect("observed assistant");
    let mut pending = None;
    let events = boundary.as_mut().map(|boundary| {
        let turn = (&boundary.turn_completed, turn_witness);
        match &mut boundary.next {
            TextOutcome::Complete(terminal) => ModelTurnBoundaryEvents::Completed {
                turn,
                attempt: (terminal, terminal_witness),
            },
            TextOutcome::Adopted(adopted) => {
                let adoption = adopted.adoption.as_ref().expect("committed adoption event");
                pending = adopted.pending_observation.as_mut().map(|receipt| {
                    Arc::make_mut(receipt).native_release_sequence = Some(adoption.sequence);
                    Arc::clone(receipt)
                });
                ModelTurnBoundaryEvents::Adopted {
                    turn,
                    adoption,
                    canonical: adopted.canonical_receipts[0]
                        .observation
                        .clone()
                        .expect("observed adoption"),
                }
            }
            TextOutcome::Stop(_) | TextOutcome::Staged(_) => {
                ModelTurnBoundaryEvents::PendingHooks { turn }
            }
        }
    });
    let shared = observation_receipt::model_turn_settlement(
        connection,
        (&provider.event, provider.witness.as_ref()),
        (canonical, Arc::clone(assistant)),
        events,
        pending,
    )
    .map(EphemeralObservation::new);
    provider.event.observation.clone_from(&shared);
    canonical.event.observation.clone_from(&shared);
    if let Some(boundary) = boundary {
        boundary.turn_completed.observation.clone_from(&shared);
        match &mut boundary.next {
            TextOutcome::Complete(terminal) => terminal.observation = shared,
            TextOutcome::Adopted(batch) => {
                batch
                    .adoption
                    .as_mut()
                    .expect("committed adoption")
                    .observation = shared;
            }
            TextOutcome::Stop(_) | TextOutcome::Staged(_) => {}
        }
    }
}

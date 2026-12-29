//! Native final-output transaction parts. The caller owns COMMIT and publication.
#[cfg(any(test, feature = "test-hooks"))]
use super::AdmissionFaultOperation;
use super::{
    Arc, ConversationStoreError, InboundSequence, MessageBlock, PublicationFrame,
    PublicationSettlement, PublicationStreamId, PublicationStreamStart, RuntimeEventEnvelope,
    SqliteConversationStore, Transaction, TranscriptCommitReceipt, append_validation, content,
    observation_receipt, params, reading, seq_to_i64, storage,
};
use crate::sqlite::canonical::canonical_observation_batch;
use crate::sqlite::canonical::canonical_observation_receipt;
use crate::sqlite::canonical::ledger::ensure_surface_head;
use crate::sqlite::canonical::set_canonical_range;
use crate::sqlite::inbox::{load_pending_until, queued};
use crate::sqlite::journal::persist_event_tx_deferred;
use crate::sqlite::journal::persist_event_tx_with_requests;
use crate::sqlite::publication::document;
use crate::sqlite::publication::prepare_publication_frames_tx;
use crate::sqlite::publication::request_outcome_is_durable;
use crate::sqlite::publication::require_publication_stream;
use crate::sqlite::publication::stage_frames_tx;
use crate::sqlite::publication::validate_canonical_publication_event;
use crate::sqlite::publication::validate_publication_generation;
use crate::sqlite::request::configuration;
use crate::sqlite::request::snapshot::ensure_publication_stream_tx;
use crate::sqlite::request::snapshot::require_started_request_with_validation;
use crate::sqlite::statements::FixedStatements;
use rustx_types::events::types::EphemeralObservation;
use rustx_types::message::types::InboundKind;
impl SqliteConversationStore {
    pub fn publication_terminal_tx(
        &self,
        transaction: &Transaction<'_>,
        start: &PublicationStreamStart,
        frames: &[PublicationFrame],
    ) -> Result<Vec<rustx_publication::PublicationFrameReceipt>, ConversationStoreError> {
        let mut requests = configuration::Validation::new(transaction);
        ensure_publication_stream_tx(&mut requests, &self.conversation_id, start)?;
        self.validate_publication_terminal_tx(&mut requests, &start.stream_id, frames)?;
        let (stream, receipts) = stage_frames_tx(transaction, frames, &self.conversation_id)?;
        Self::finish_publication_terminal_tx(transaction, &start.stream_id, frames, &stream)?;
        Ok(receipts)
    }

    fn final_publication_terminal_tx(
        &self,
        requests: &mut configuration::Validation<'_, '_>,
        stream_id: &PublicationStreamId,
        frames: &[PublicationFrame],
    ) -> Result<(), ConversationStoreError> {
        let transaction = requests.transaction();
        self.validate_publication_terminal_tx(requests, stream_id, frames)?;
        let stream = prepare_publication_frames_tx(transaction, frames)?;
        Self::finish_publication_terminal_tx(transaction, stream_id, frames, &stream)
    }

    fn validate_publication_terminal_tx(
        &self,
        requests: &mut configuration::Validation<'_, '_>,
        stream_id: &PublicationStreamId,
        frames: &[PublicationFrame],
    ) -> Result<(), ConversationStoreError> {
        let transaction = requests.transaction();
        if frames.is_empty() {
            return Err(ConversationStoreError::PublicationViolation(
                "the publication terminal transaction must carry a final frame".to_owned(),
            ));
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if Self::consume(&self.fail_publication_terminal_remaining) {
            return Err(storage("fault injected: publication terminal commit"));
        }
        let stream = require_publication_stream(transaction, stream_id)?;
        let (snapshot, _, completed_sequence) = require_started_request_with_validation(
            requests,
            &self.conversation_id,
            &stream.start.request_id,
        )?;
        validate_publication_generation(&snapshot, &stream.start)?;
        if !request_outcome_is_durable(
            transaction,
            &self.conversation_id,
            &snapshot,
            completed_sequence,
        )? {
            return Err(ConversationStoreError::PublicationViolation(format!(
                "publication terminal for {stream_id} has no durable provider outcome for request {}",
                stream.start.request_id
            )));
        }
        Ok(())
    }

    fn finish_publication_terminal_tx(
        transaction: &Transaction<'_>,
        stream_id: &PublicationStreamId,
        frames: &[PublicationFrame],
        stream: &rustx_publication::PublicationStreamRecord,
    ) -> Result<(), ConversationStoreError> {
        if stream.start.stream_id != *stream_id {
            return Err(ConversationStoreError::PublicationViolation(format!(
                "terminal frames belong to publication stream {}, not {stream_id}",
                stream.start.stream_id
            )));
        }
        if stream.terminal_sequence.is_some() {
            return Err(ConversationStoreError::PublicationViolation(format!(
                "publication stream {stream_id} already committed its terminal boundary"
            )));
        }
        let terminal_sequence = frames
            .last()
            .map(|frame| frame.sequence)
            .ok_or_else(|| storage("terminal frames are empty"))?;
        document::terminal(transaction, stream_id, terminal_sequence)
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    pub fn canonical_publication_tx(
        &self,
        requests: &mut configuration::Validation<'_, '_>,
        validation: &mut append_validation::Batch,
        stream_id: &PublicationStreamId,
        message: &MessageBlock,
        event: RuntimeEventEnvelope,
        final_frames: &[PublicationFrame],
    ) -> Result<(super::journal::PersistedEvent, TranscriptCommitReceipt), ConversationStoreError>
    {
        let transaction = requests.transaction();
        let stream = require_publication_stream(transaction, stream_id)?;
        let (snapshot, _, completed_sequence) = require_started_request_with_validation(
            requests,
            &self.conversation_id,
            &stream.start.request_id,
        )?;
        validate_publication_generation(&snapshot, &stream.start)?;
        validate_canonical_publication_event(
            &self.conversation_id,
            &stream.start,
            message,
            &event,
        )?;
        if let Some(settlement) = stream.settlement {
            return Err(ConversationStoreError::PublicationViolation(format!(
                "publication stream {stream_id} already settled as {}; canonical acceptance is permanently forbidden",
                settlement.as_str()
            )));
        }
        if stream.terminal_sequence.is_none() {
            return Err(ConversationStoreError::PublicationViolation(format!(
                "publication stream {stream_id} has no durable publication terminal; canonical acceptance requires U"
            )));
        }
        if !matches!(message, MessageBlock::Assistant(_)) {
            return Err(ConversationStoreError::PublicationViolation(format!(
                "canonical acceptance of publication stream {stream_id} requires an Assistant message"
            )));
        }
        if !request_outcome_is_durable(
            transaction,
            &self.conversation_id,
            &snapshot,
            completed_sequence,
        )? {
            return Err(ConversationStoreError::PublicationViolation(format!(
                "canonical acceptance of publication stream {stream_id} has no durable provider outcome for request {}",
                stream.start.request_id
            )));
        }
        ensure_surface_head(transaction)?;

        let mut arguments = content::publication_arguments(transaction, stream_id, final_frames)?;
        if let MessageBlock::Assistant(assistant) = message {
            arguments.retain(|block, raw| {
                matches!(
                    assistant.content.get(*block as usize),
                    Some(rustx_types::message::types::AssistantContentBlock::ToolCall(call))
                        if call.arguments_error.is_none()
                            && serde_json::from_str::<serde_json::Value>(raw).ok().as_ref()
                                == Some(&call.arguments)
                )
            });
        }
        let (transcript_cursor, persisted) =
            validation.append_with(transaction, message, None, true, |entry| {
                #[cfg(any(test, feature = "test-hooks"))]
                if Self::consume(&self.fail_event_remaining) {
                    return Err(storage("fault injected: canonical publication commit"));
                }
                persist_event_tx_with_requests(
                    &self.conn.event_guard,
                    requests,
                    &self.conversation_id,
                    event,
                    false,
                    None,
                    Some(super::journal::CanonicalCommit {
                        message: entry,
                        raw_arguments: Some(&arguments),
                        code_mode_store: None,
                    }),
                    None,
                    None,
                )
            })?;
        let transcript_cursor = transcript_cursor.ok_or_else(|| {
            ConversationStoreError::InvalidReference(
                "canonical publication must receive a transcript cursor".into(),
            )
        })?;
        document::settle(transaction, stream_id, PublicationSettlement::Canonical)?;
        let mut receipt = canonical_observation_receipt(
            transaction,
            &self.conversation_id,
            message,
            Some(transcript_cursor),
            persisted.event.tool_occurrence.clone(),
        )?;
        let sequence = persisted.event.sequence;
        set_canonical_range(&mut receipt, Some((sequence, sequence)));
        Ok((persisted, receipt))
    }

    #[allow(clippy::too_many_lines)]
    pub fn adopt_pending_tx(
        &self,
        transaction: &Transaction<'_>,
        validation: &mut append_validation::Batch,
        watermark: InboundSequence,
        attempt_id: Option<rustx_types::runtime::identity::AttemptId>,
        at_request_start: bool,
    ) -> Result<crate::AdoptedBatch, ConversationStoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        if let Some(probe) = self
            .pending_adoption_transaction_probe
            .lock()
            .unwrap()
            .take()
        {
            probe();
        }
        ensure_surface_head(transaction)?;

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
        if let Some(attempt) = &attempt_id
            && items
                .iter()
                .any(|item| item.message.source == rustx_types::message::types::UserSource::Human)
        {
            self.hook_journal().retire_stop(
                transaction,
                attempt,
                rustx_types::hooks::HookDisposition::DisplacedBySteering,
                false,
            )?;
        }
        for item in &mut items {
            let block = crate::canonical_block(&item.message);
            let expected_visible = !matches!(
                item.message.kind,
                rustx_types::message::types::InboundKind::Context(_)
            );
            let cursor = validation.append(transaction, &block, Some(item))?;
            if cursor.is_some() != expected_visible {
                return Err(ConversationStoreError::InvalidReference(format!(
                    "adopted inbound {} transcript visibility mismatch: {:?}",
                    item.message_id, cursor
                )));
            }
            item.transcript_cursor = cursor;
        }
        let mut adopted_count = 0;
        for item in &items {
            let adopt = if item.message.source == rustx_types::message::types::UserSource::Fleet {
                concat!("UPDATE submissions SET status='adopted', record=json_object('id',record->>'$.id','intent',record->>'$.intent','fleet_verified',1)
                         WHERE ", queued!(), " AND inbound_sequence=?1 AND record->>'$.fleet_verified'=1")
            } else if matches!(
                item.message.source,
                rustx_types::message::types::UserSource::Session { .. }
            ) {
                concat!("UPDATE submissions SET status='adopted', record=json_object('id',record->>'$.id','intent',record->>'$.kind')
                         WHERE ", queued!(), " AND inbound_sequence=?1 AND correlation GLOB 'peer:*'")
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
            return Err(ConversationStoreError::InvalidReference(
                "pending adoption updated a different set of rows".into(),
            ));
        }
        if !items.is_empty() {
            if attempt_id.is_none()
                && items.iter().any(|item| {
                    crate::inbox::is_job(item) && item.message.kind == InboundKind::QueuedMessage
                })
            {
                super::inbox::record_job_wake(transaction)?;
            }
            transaction.execute_cached("UPDATE conversations SET record=json_set(record,'$.pending_count',(record->>'$.pending_count')-?1,'$.mutation',(record->>'$.mutation')+1) WHERE rowid=rustx_conversation_row()",[items.len() as u64]).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        }
        let mut adoption = None;
        if !items.is_empty() {
            let fact = crate::inbox::inbound_adoption_event(
                &self.conversation_id,
                attempt_id,
                items.iter().map(|item| item.message_id.clone()).collect(),
            );
            adoption = Some(
                persist_event_tx_deferred(
                    &self.conn.event_guard,
                    transaction,
                    &self.conversation_id,
                    fact,
                )?
                .event,
            );
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if self.consume_admission_fault(AdmissionFaultOperation::AdoptPendingBatch)
            || Self::consume(&self.fail_adopt_remaining)
        {
            return Err(storage("fault injected: adopt commit"));
        }
        let read_cut = reading::cut(transaction, &self.conversation_id)?;
        let canonical_receipts = canonical_observation_batch(
            transaction,
            &self.conversation_id,
            &items
                .iter()
                .map(|item| (&item.message_id, item.transcript_cursor))
                .collect::<Vec<_>>(),
            adoption
                .as_ref()
                .map(|event| (event.sequence, event.sequence)),
        )?;
        let pending_observation = observation_receipt::pending(
            transaction,
            &self.conversation_id,
            None,
            None,
            Some((watermark.get(), items.len() as u64)),
        );
        Ok(crate::AdoptedBatch {
            pending_observation,
            canonical_receipts,
            read_cut,
            items,
            adoption,
        })
    }
}

impl SqliteConversationStore {
    #[allow(clippy::too_many_lines)]
    pub fn settle_model_turn_native(
        &self,
        settlement: crate::ModelTurnSettlement<'_>,
    ) -> Result<crate::CommittedModelTurn, ConversationStoreError> {
        use crate::{CommittedModelTurn, CommittedModelTurnBoundary};
        let store = self.clone();
        let start_tools = settlement.start_tools.to_vec();
        let pre_tool_hooks = settlement.pre_tool_hooks.cloned();
        let stop_hooks = settlement.stop_hooks.cloned();
        let start = settlement.start.clone();
        let frames = settlement.frames.to_vec();
        let assistant = settlement.assistant.clone();
        let provider = settlement.provider;
        let canonical = settlement.canonical;
        let boundary = settlement.boundary;
        let (committed, validation) = self.write_batch_without_prefix(move |transaction| {
            let settlement = crate::ModelTurnSettlement {
                start_tools: &start_tools,
                pre_tool_hooks: pre_tool_hooks.as_ref(),
                stop_hooks: stop_hooks.as_ref(),
                start: &start,
                frames: &frames,
                assistant: &assistant,
                provider,
                canonical,
                boundary,
            };
            let mut validation = append_validation::Batch::begin(&store.conn.append_validation);
            let final_frames = store
                .conn
                .held_publication
                .lock()
                .expect("held publication")
                .as_ref()
                .filter(|live| live.matches(settlement.start) && !live.pending.is_empty())
                .map(|live| [live.pending.as_slice(), settlement.frames].concat());
            let frames = final_frames.as_deref().unwrap_or(settlement.frames);
            let mut requests = configuration::Validation::new(transaction);
            let stream =
                ensure_publication_stream_tx(&mut requests, &store.conversation_id, settlement.start)?;
            if stream.terminal_sequence.is_some() || stream.settlement.is_some() {
                return Err(ConversationStoreError::PublicationViolation(
                    "model output is already terminal or settled".into(),
                ));
            }
            if settlement.provider.conversation_id != store.conversation_id
                || settlement.provider.attempt_id != Some(stream.start.attempt_id.clone())
                || settlement.provider.turn_id.as_ref() != Some(&stream.start.turn_id)
                || !matches!(&settlement.provider.event, super::RuntimeEvent::ModelRequestCompleted { request_id, .. } if request_id == &stream.start.request_id)
            {
                return Err(ConversationStoreError::PublicationViolation(
                    "model completion does not own the stream".into(),
                ));
            }
            let (_, _, prior_completion) = require_started_request_with_validation(
                &mut requests,
                &store.conversation_id,
                &stream.start.request_id,
            )?;
            if prior_completion.is_some() {
                return Err(ConversationStoreError::PublicationViolation(
                    "model output already has a provider completion".into(),
                ));
            }
            let super::RuntimeEvent::ModelRequestCompleted { finish_reason, .. } =
                &settlement.provider.event
            else {
                unreachable!("validated completion")
            };
            let finish_reason = finish_reason.clone();
            let has_tools = matches!(settlement.assistant, MessageBlock::Assistant(message) if message.content.iter().any(|block| matches!(block, rustx_types::message::types::AssistantContentBlock::ToolCall(_))));
            if has_tools == settlement.boundary.is_some() {
                return Err(ConversationStoreError::PublicationViolation(
                    "model settlement has the wrong tool/inbox boundary".into(),
                ));
            }
            if let Some(hooks) = settlement.pre_tool_hooks {
                if !has_tools
                    || hooks.phase != rustx_types::hooks::HookPhase::PreToolUse
                    || hooks.attempt_id.as_ref() != Some(&settlement.start.attempt_id)
                    || hooks.turn_id.as_ref() != Some(&settlement.start.turn_id)
                {
                    return Err(ConversationStoreError::InvalidReference(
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
            let mut provider = persist_event_tx_with_requests(
                &store.conn.event_guard,
                &mut requests,
                &store.conversation_id,
                settlement.provider,
                false,
                None,
                None,
                None,
                None,
            )?;
            super::process_death::reach("during:model_settlement_provider");
            store.final_publication_terminal_tx(&mut requests, &settlement.start.stream_id, frames)?;
            super::process_death::reach("during:model_settlement_frames");
            let (canonical, mut canonical_receipt) = store.canonical_publication_tx(
                &mut requests,
                &mut validation,
                &settlement.start.stream_id,
                settlement.assistant,
                settlement.canonical,
                frames,
            )?;
            let previous_members = canonical.facts.members;
            let mut canonical = canonical.event;
            super::process_death::reach("during:model_settlement_canonical");
            let mut turn_facts = None;
            let mut terminal_facts = None;
            let mut boundary = if let Some(boundary) = settlement.boundary {
                if !matches!(
                    boundary.turn_completed.event,
                    super::RuntimeEvent::TurnCompleted
                ) || !matches!(&boundary.attempt_completed.event, super::RuntimeEvent::AttemptCompleted { attempt_id, finish_reason: terminal_reason } if attempt_id == &stream.start.attempt_id && terminal_reason == &finish_reason)
                    || [&boundary.turn_completed, &boundary.attempt_completed]
                        .iter()
                        .any(|event| {
                            event.conversation_id != store.conversation_id
                                || event.attempt_id != Some(stream.start.attempt_id.clone())
                        })
                    || boundary.turn_completed.turn_id.as_ref() != Some(&stream.start.turn_id)
                    || boundary.attempt_completed.turn_id.is_some()
                {
                    return Err(ConversationStoreError::PublicationViolation(
                        "model boundary does not own the stream".into(),
                    ));
                }
                let turn_completed = persist_event_tx_deferred(
                    &store.conn.event_guard,
                    transaction,
                    &store.conversation_id,
                    boundary.turn_completed,
                )?;
                turn_facts = Some(turn_completed.facts);
                let turn_completed = turn_completed.event;
                let (adopted, attempt_completed) = if let Some(crate::BoundaryInput::StageForRequest) = boundary.pending {
                    (None, None)
                } else if let Some(crate::BoundaryInput::Adopt(watermark)) = boundary.pending {
                    let adopted = store.adopt_pending_tx(
                        transaction,
                        &mut validation,
                        watermark,
                        Some(stream.start.attempt_id.clone()),
                        false,
                    )?;
                    if adopted.items.is_empty() {
                        return Err(ConversationStoreError::PublicationViolation(
                            "selected model boundary inbox became empty".into(),
                        ));
                    }
                    (Some(adopted), None)
                } else {
                    let pending: bool = transaction
                        .query_row_cached(
                            concat!(
                                "SELECT EXISTS(SELECT 1 FROM submissions INDEXED BY submissions_queued WHERE ",
                                queued!(),
                                " AND (json_extract(record,'$.kind')='message' OR json_type(record,'$.kind.goal_continuation') IS NOT NULL)
                                        AND (?1=0 OR json_extract(record,'$.source')='human'))"
                            ),
                            [settlement.stop_hooks.is_some()],
                            |row| row.get(0),
                        )
                        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
                    if pending {
                        return Err(ConversationStoreError::PublicationViolation(
                            "empty model boundary has pending steering input".into(),
                        ));
                    }
                    if let Some(plan) = settlement.stop_hooks {
                        if plan.phase != rustx_types::hooks::HookPhase::Stop
                            || plan.attempt_id.as_ref() != Some(&stream.start.attempt_id)
                            || plan.turn_id.as_ref() != Some(&stream.start.turn_id)
                        {
                            return Err(ConversationStoreError::InvalidReference(
                                "Stop plan belongs to a different completed turn".into(),
                            ));
                        }
                        super::hooks::reserve(
                            transaction,
                            plan,
                            Some(chrono::Utc::now()),
                            &store.conn.hook_clock,
                        )?;
                        let frontier = super::recovery_frontier::read(transaction)?;
                        if frontier.stop_boundary.is_some() {
                            return Err(storage("stop continuation already reserved or spent"));
                        }
                        let stop = crate::hooks::StopBoundary {
                            attempt_id: stream.start.attempt_id.clone(),
                            turn_id: stream.start.turn_id.clone(),
                            key: plan.key.clone(),
                            finish_reason: finish_reason.clone(),
                            state: crate::hooks::StopBoundaryState::PendingHooks,
                        };
                        store.hook_journal().stop_transition(
                            transaction,
                            &stream.start.attempt_id,
                            Some(stop),
                        )?;
                        (None, None)
                    } else {
                        #[cfg(any(test, feature = "test-hooks"))]
                        {
                            store.terminal_event_attempts
                                .fetch_add(1, super::Ordering::SeqCst);
                            if Self::consume(&store.fail_terminal_event_remaining) {
                                return Err(storage("fault injected: final model terminal commit"));
                            }
                        }
                        let terminal = persist_event_tx_with_requests(
                            &store.conn.event_guard,
                            &mut configuration::Validation::new(transaction),
                            &store.conversation_id,
                            boundary.attempt_completed,
                            false,
                            None,
                            None,
                            previous_members.as_ref(),
                            None,
                        )?;
                        terminal_facts = Some(terminal.facts);
                        (None, Some(terminal.event))
                    }
                };
                Some(CommittedModelTurnBoundary {
                    turn_completed,
                    adopted,
                    attempt_completed,
                })
            } else {
                None
            };
            install_model_settlement_observation(
                transaction,
                &store.conversation_id,
                &mut provider,
                &mut canonical,
                &mut canonical_receipt,
                boundary.as_mut(),
                turn_facts.as_ref(),
                terminal_facts.as_ref(),
            );
            let mut tool_intent = Vec::new();
            if let MessageBlock::Assistant(assistant) = settlement.assistant {
                for block in &assistant.content {
                    let rustx_types::message::types::AssistantContentBlock::ToolCall(call) = block
                    else {
                        continue;
                    };
                    for event in std::iter::once(super::RuntimeEvent::ToolCallRequested {
                        tool_call_id: call.id.clone(),
                        tool_id: call.tool_id.clone(),
                    })
                    .chain(settlement.start_tools.contains(&call.id).then(|| {
                        super::RuntimeEvent::ToolExecutionStarted {
                            tool_call_id: call.id.clone(),
                            tool_id: call.tool_id.clone(),
                        }
                    })) {
                        super::process_death::reach_event("before:event", &event);
                        let envelope = RuntimeEventEnvelope {
                            event_id: rustx_types::runtime::identity::EventId::new(""),
                            sequence: 0,
                            observation: None,
                            event,
                            ..canonical.clone()
                        };
                        tool_intent.push(
                            super::journal::persist_event_tx(
                                &store.conn.event_guard,
                                transaction,
                                &store.conversation_id,
                                envelope,
                            )?
                            .event,
                        );
                    }
                }
            }
            super::process_death::reach("before:settle_model_turn");
            Ok((CommittedModelTurn {
                tool_intent,
                provider: provider.event,
                canonical,
                canonical_receipt,
                boundary,
            }, validation))
        })?;
        validation.after_commit();
        super::process_death::reach("after:settle_model_turn");
        for event in &committed.tool_intent {
            super::process_death::reach_event("after:event", &event.event);
        }
        Ok(committed)
    }
}

#[allow(clippy::too_many_arguments)]
fn install_model_settlement_observation(
    connection: &super::Connection,
    conversation: &super::ConversationId,
    provider: &mut super::journal::PersistedEvent,
    canonical: &mut RuntimeEventEnvelope,
    canonical_receipt: &mut TranscriptCommitReceipt,
    mut boundary: Option<&mut crate::CommittedModelTurnBoundary>,
    turn_facts: Option<&super::append_facts::Facts>,
    terminal_facts: Option<&super::append_facts::Facts>,
) {
    use observation_receipt::ModelTurnBoundaryEvents;
    let last = boundary.as_ref().map_or(canonical.sequence, |boundary| {
        boundary
            .attempt_completed
            .as_ref()
            .or_else(|| {
                boundary
                    .adopted
                    .as_ref()
                    .and_then(|adopted| adopted.adoption.as_ref())
            })
            .unwrap_or(&boundary.turn_completed)
            .sequence
    });
    Arc::make_mut(&mut canonical_receipt.observation).native_release_sequence = Some(last);
    let assistant = Arc::clone(&canonical_receipt.observation);
    let mut release = (*assistant).clone();
    let mut adoption_canonical = None;
    let mut pending = None;
    if let Some(adopted) = boundary
        .as_mut()
        .and_then(|boundary| boundary.adopted.as_mut())
    {
        let mut canonical = Arc::clone(&adopted.canonical_receipts[0].observation);
        Arc::make_mut(&mut canonical).native_release_sequence = Some(last);
        for receipt in &mut adopted.canonical_receipts {
            receipt.observation = Arc::clone(&canonical);
        }
        if let Some(receipt) = &mut adopted.pending_observation {
            Arc::make_mut(receipt).native_release_sequence = Some(last);
            pending = Some(Arc::clone(receipt));
        }
        release = (*canonical).clone();
        release.first_position = assistant.first_position;
        release.count += assistant.count;
        release.last_transcript = release
            .last_transcript
            .into_iter()
            .chain(assistant.last_transcript)
            .max();
        release.source_unavailable |= assistant.source_unavailable;
        adoption_canonical = Some(canonical);
    }
    release.journal_range = Some((provider.event.sequence, last));
    let events = boundary.as_ref().map(|boundary| {
        if let Some(attempt) = &boundary.attempt_completed {
            ModelTurnBoundaryEvents::Completed {
                turn: (&boundary.turn_completed, turn_facts),
                attempt: (attempt, terminal_facts),
            }
        } else if boundary.adopted.is_none() {
            ModelTurnBoundaryEvents::PendingHooks {
                turn: (&boundary.turn_completed, turn_facts),
            }
        } else {
            ModelTurnBoundaryEvents::Adopted {
                turn: (&boundary.turn_completed, turn_facts),
                adoption: boundary
                    .adopted
                    .as_ref()
                    .and_then(|adopted| adopted.adoption.as_ref())
                    .expect("committed adoption event"),
                canonical: adoption_canonical.expect("committed adoption canonical receipt"),
            }
        }
    });
    let shared = observation_receipt::model_turn_settlement(
        connection,
        conversation,
        (&provider.event, Some(&provider.facts)),
        (canonical, assistant),
        events,
        Arc::new(release),
        pending,
    )
    .map(EphemeralObservation::new);
    provider.event.observation.clone_from(&shared);
    canonical.observation.clone_from(&shared);
    if let Some(boundary) = boundary {
        boundary.turn_completed.observation.clone_from(&shared);
        if let Some(terminal) = &mut boundary.attempt_completed {
            terminal.observation.clone_from(&shared);
        }
        if let Some(adoption) = boundary
            .adopted
            .as_mut()
            .and_then(|adopted| adopted.adoption.as_mut())
        {
            adoption.observation = shared;
        }
    }
}

//! Auxiliary Call/request start and settlement commits; each runs in one write transaction.

use super::{
    AuxiliaryAuditCut, AuxiliaryAuditFact, AuxiliaryCallId, AuxiliaryCallStart,
    AuxiliaryCallStartCommit, AuxiliaryCommitDisposition, AuxiliaryRequestStart,
    AuxiliaryRequestStartCommit, AuxiliarySettlementCommit, AuxiliaryWriteFailure,
    ConversationStoreError, DateTime, ModelRequestOwner, RequestId, RuntimeEvent,
    RuntimeEventEnvelope, SqliteConversationStore, Transaction, Utc, audit_fact_bytes,
    call_audit_at_tx, call_row_tx, call_start_matches, call_started_event_id, event_at_connection,
    has_call_journal_fact_tx, journal_prefix, owner_row_tx, persist_event_tx, request_audit_at_tx,
    request_row_tx, request_start_matches, request_started_event_id, require_audit_fact,
    same_terminal_envelope, storage, validate_call_start_input, validate_request_start_input,
    validate_settlement_pair, validate_terminal_envelope_shape,
};

impl SqliteConversationStore {
    pub(super) fn run_auxiliary_write<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&Transaction<'_>) -> Result<T, ConversationStoreError> + Send + 'static,
    ) -> Result<T, AuxiliaryWriteFailure> {
        // A rejected operation is definitive only after the writer confirms
        // rollback. A failing transaction commit requires reconciliation.
        let operation_error = std::sync::Arc::new(std::sync::Mutex::new(None));
        let rejected = operation_error.clone();
        let outcome = self.write_batch_if(true, move |transaction| match operation(transaction) {
            Ok(value) => Ok(Some(value)),
            Err(error) => {
                let rolled_back = transaction.is_autocommit();
                *rejected.lock().expect("auxiliary write outcome") = Some((error, rolled_back));
                Ok(None)
            }
        });
        let rejection = operation_error
            .lock()
            .expect("auxiliary write outcome")
            .take();
        match (outcome, rejection) {
            (Ok(Some(value)), _) => Ok(value),
            (Ok(None), Some((error, _)))
            | (Err(_), Some((error, true)))
            | (Err(error @ ConversationStoreError::OperationCancelled), _) => {
                Err(AuxiliaryWriteFailure::known(error))
            }
            (Err(error), _) => Err(AuxiliaryWriteFailure::unknown(error)),
            (Ok(None), None) => unreachable!("rejected auxiliary write has an error"),
        }
    }

    pub fn commit_auxiliary_call_start(
        &self,
        start: &AuxiliaryCallStart,
        timestamp: DateTime<Utc>,
    ) -> Result<AuxiliaryCallStartCommit, AuxiliaryWriteFailure> {
        self.commit_auxiliary_call_start_bound(start, timestamp, None, std::sync::Arc::default())
    }

    #[allow(clippy::too_many_lines)] // Keep idempotent replay and the atomic fresh-start transaction together.
    pub fn commit_auxiliary_call_start_bound(
        &self,
        start: &AuxiliaryCallStart,
        timestamp: DateTime<Utc>,
        source: Option<&crate::auxiliary::AuxiliaryTitleSourceBinding>,
        ranges: std::sync::Arc<[rustx_types::model::auxiliary::AuxiliarySourceRange]>,
    ) -> Result<AuxiliaryCallStartCommit, AuxiliaryWriteFailure> {
        validate_call_start_input(start).map_err(AuxiliaryWriteFailure::known)?;
        super::sources::validate(start, &ranges).map_err(AuxiliaryWriteFailure::known)?;
        let store = self.clone();
        let start = start.clone();
        let source = source.cloned();
        self.run_auxiliary_write(move |transaction| {
            let start = &start;
            let source = source.as_ref();
            if let Some(existing) = call_row_tx(transaction, &start.call_id)? {
                let event = event_at_connection(transaction, existing.started_sequence)?
                    .ok_or_else(|| {
                        ConversationStoreError::InvalidReference(format!(
                            "auxiliary Call {} has no start fact",
                            start.call_id
                        ))
                    })?;
                if !call_start_matches(&event, start)
                    || event.event_id != call_started_event_id(&start.call_id)
                {
                    return Err(ConversationStoreError::InvalidReference(format!(
                        "auxiliary Call {} was retried with a conflicting payload",
                        start.call_id
                    )));
                }
                require_audit_fact(
                    transaction,
                    event.sequence,
                    "call_started",
                    &start.call_id,
                    None,
                    None,
                )?;
                let call = call_audit_at_tx(
                    transaction,
                    &store.conversation_id,
                    &start.call_id,
                    AuxiliaryAuditCut {
                        journal: event.sequence,
                    },
                )?
                .ok_or_else(|| {
                    ConversationStoreError::InvalidReference(
                        "existing auxiliary Call is missing from its audit index".into(),
                    )
                })?;
                if let Some(source) = source {
                    super::title::confirm_association(transaction, &start.call_id, source)?;
                }
                return Ok(AuxiliaryCallStartCommit {
                    disposition: AuxiliaryCommitDisposition::IdempotentReplay,
                    call,
                    event,
                });
            }
            if has_call_journal_fact_tx(transaction, &start.call_id)? {
                return Err(ConversationStoreError::InvalidReference(format!(
                    "auxiliary Call {} has Journal evidence without a start index",
                    start.call_id
                )));
            }
            super::sources::publish(transaction, &store.conversation_id, start, &ranges)?;
            let event = RuntimeEventEnvelope {
                tool_occurrence: None,
                observation: None,
                event_id: call_started_event_id(&start.call_id),
                sequence: 0,
                conversation_id: store.conversation_id.clone(),
                attempt_id: None,
                turn_id: None,
                timestamp,
                event: RuntimeEvent::AuxiliaryCallStarted {
                    call_id: start.call_id.clone(),
                    purpose: start.purpose.clone(),
                    trigger: start.trigger.clone(),
                    business_source: start.business_source.clone(),
                    input: start.input.clone(),
                    semantic_input_fingerprint: start.semantic_input_fingerprint.clone(),
                    invocation_fingerprint: start.invocation_fingerprint.clone(),
                    selected_message_ids: start.selected_message_ids.clone(),
                },
            };
            let persisted = persist_event_tx(
                &store.conn.event_guard,
                transaction,
                &store.conversation_id,
                event,
            )?;
            if let Some(source) = source {
                super::title::associate(transaction, &store.conversation_id, start, source)?;
            }
            super::rows::write_call_task(
                transaction,
                &store.conversation_id,
                &start.call_id,
                &super::rows::CallTask {
                    invocation: None,
                    requests: Vec::new(),
                    title_source: source.map(|source| source.message_id.clone()),
                },
                crate::records::tasks::PENDING,
            )?;
            let cut = AuxiliaryAuditCut {
                journal: persisted.event.sequence,
            };
            let call = call_audit_at_tx(transaction, &store.conversation_id, &start.call_id, cut)?
                .ok_or_else(|| {
                    ConversationStoreError::InvalidReference(
                        "committed auxiliary Call is missing from its audit index".into(),
                    )
                })?;
            audit_fact_bytes(
                AuxiliaryAuditFact::CallStarted(call.clone()),
                persisted.event.sequence,
            )?;
            Ok(AuxiliaryCallStartCommit {
                disposition: AuxiliaryCommitDisposition::NewlyCommitted,
                call,
                event: persisted.event,
            })
        })
    }

    #[allow(clippy::too_many_lines)]
    pub fn commit_auxiliary_request_start(
        &self,
        start: &AuxiliaryRequestStart,
        timestamp: DateTime<Utc>,
    ) -> Result<AuxiliaryRequestStartCommit, AuxiliaryWriteFailure> {
        validate_request_start_input(start).map_err(AuxiliaryWriteFailure::known)?;
        let store = self.clone();
        let start = start.clone();
        self.run_auxiliary_write(move |transaction| {
            let start = &start;
            if let Some(existing) = request_row_tx(transaction, &start.request_id)? {
                let event = event_at_connection(transaction, existing.started_sequence)?
                    .ok_or_else(|| {
                        ConversationStoreError::InvalidReference(format!(
                            "auxiliary request {} has no start fact",
                            start.request_id
                        ))
                    })?;
                if !request_start_matches(&event, start)
                    || existing.invocation != start.invocation
                    || event.event_id != request_started_event_id(&start.request_id)
                {
                    return Err(ConversationStoreError::InvalidReference(format!(
                        "auxiliary request {} was retried with a conflicting payload",
                        start.request_id
                    )));
                }
                require_audit_fact(
                    transaction,
                    event.sequence,
                    "request_started",
                    &start.call_id,
                    Some(&start.request_id),
                    Some(start.ordinal),
                )?;
                let indexed = owner_row_tx(transaction, &start.request_id)?.ok_or_else(|| {
                    ConversationStoreError::InvalidReference(format!(
                        "auxiliary request {} is missing its owner index",
                        start.request_id
                    ))
                })?;
                if indexed.owner
                    != (ModelRequestOwner::Auxiliary {
                        call_id: start.call_id.clone(),
                        ordinal: start.ordinal,
                    })
                {
                    return Err(ConversationStoreError::InvalidReference(format!(
                        "auxiliary request {} owner index conflicts with its start",
                        start.request_id
                    )));
                }
                let request = request_audit_at_tx(
                    transaction,
                    &store.conversation_id,
                    &start.request_id,
                    AuxiliaryAuditCut {
                        journal: event.sequence,
                    },
                )?
                .ok_or_else(|| {
                    ConversationStoreError::InvalidReference(
                        "existing auxiliary request is missing from its audit index".into(),
                    )
                })?;
                return Ok(AuxiliaryRequestStartCommit {
                    disposition: AuxiliaryCommitDisposition::IdempotentReplay,
                    request,
                    event,
                });
            }
            if crate::sqlite::request::snapshot::has_request_journal_fact_tx(
                transaction,
                &start.request_id,
            )? {
                return Err(ConversationStoreError::InvalidReference(format!(
                    "auxiliary request {} has Journal evidence without a request-start index",
                    start.request_id
                )));
            }
            if start.ordinal > 0 {
                let first = super::rows::first_call_request(
                    transaction,
                    &store.conversation_id,
                    &start.call_id,
                )?
                .ok_or_else(|| storage("auxiliary retry lacks its original request identity"))?;
                if first.model != start.model || first.invocation != start.invocation {
                    return Err(ConversationStoreError::InvalidReference(
                        "auxiliary retry changed its frozen model binding".into(),
                    ));
                }
            }
            let event = RuntimeEventEnvelope {
                tool_occurrence: None,
                observation: None,
                event_id: request_started_event_id(&start.request_id),
                sequence: 0,
                conversation_id: store.conversation_id.clone(),
                attempt_id: None,
                turn_id: None,
                timestamp,
                event: RuntimeEvent::ModelRequestStarted {
                    owner: ModelRequestOwner::Auxiliary {
                        call_id: start.call_id.clone(),
                        ordinal: start.ordinal,
                    },
                    request_id: start.request_id.clone(),
                    model: start.model.clone(),
                },
            };
            let persisted = persist_event_tx(
                &store.conn.event_guard,
                transaction,
                &store.conversation_id,
                event,
            )?;
            let mut task =
                super::rows::read_call_task(transaction, &store.conversation_id, &start.call_id)?
                    .ok_or_else(|| storage("auxiliary Call has no task"))?;
            if start.ordinal == 0 {
                task.invocation = Some(start.invocation.clone());
            }
            task.requests.push(start.request_id.clone());
            super::rows::write_call_task(
                transaction,
                &store.conversation_id,
                &start.call_id,
                &task,
                crate::records::tasks::RUNNING,
            )?;
            let cut = AuxiliaryAuditCut {
                journal: persisted.event.sequence,
            };
            let request =
                request_audit_at_tx(transaction, &store.conversation_id, &start.request_id, cut)?
                    .ok_or_else(|| {
                    ConversationStoreError::InvalidReference(
                        "committed auxiliary request is missing from its audit index".into(),
                    )
                })?;
            audit_fact_bytes(
                AuxiliaryAuditFact::RequestStarted(request.clone()),
                persisted.event.sequence,
            )?;
            Ok(AuxiliaryRequestStartCommit {
                disposition: AuxiliaryCommitDisposition::NewlyCommitted,
                request,
                event: persisted.event,
            })
        })
    }

    #[allow(clippy::too_many_lines)]
    pub fn commit_auxiliary_request_settlement(
        &self,
        request_terminal: RuntimeEventEnvelope,
        call_settled: RuntimeEventEnvelope,
    ) -> Result<AuxiliarySettlementCommit, AuxiliaryWriteFailure> {
        validate_settlement_pair(
            &self.conversation_id,
            &request_terminal,
            &call_settled,
            true,
        )
        .map_err(AuxiliaryWriteFailure::known)?;
        let (request_id, call_id) = settlement_ids(&request_terminal, &call_settled)
            .map_err(AuxiliaryWriteFailure::known)?;
        let store = self.clone();
        self.run_auxiliary_write(move |transaction| {
            let request = request_row_tx(transaction, &request_id)?.ok_or_else(|| {
                ConversationStoreError::InvalidReference(format!(
                    "auxiliary request settlement names unstarted request {request_id}"
                ))
            })?;
            let call = call_row_tx(transaction, &call_id)?.ok_or_else(|| {
                ConversationStoreError::InvalidReference(format!(
                    "auxiliary request settlement names unstarted Call {call_id}"
                ))
            })?;
            if let (Some(request_sequence), Some(call_sequence)) =
                (request.terminal_sequence, call.settled_sequence)
            {
                let stored_request = event_at_connection(transaction, request_sequence)?
                    .ok_or_else(|| {
                        ConversationStoreError::InvalidReference(
                            "auxiliary request terminal index has no Journal fact".into(),
                        )
                    })?;
                let stored_call =
                    event_at_connection(transaction, call_sequence)?.ok_or_else(|| {
                        ConversationStoreError::InvalidReference(
                            "auxiliary Call settlement index has no Journal fact".into(),
                        )
                    })?;
                if !same_terminal_envelope(&stored_request, &request_terminal)
                    || !same_terminal_envelope(&stored_call, &call_settled)
                {
                    return Err(ConversationStoreError::InvalidReference(format!(
                        "auxiliary request {request_id} settlement was retried with a conflicting payload"
                    )));
                }
                let cut = AuxiliaryAuditCut {
                    journal: journal_prefix(transaction)?,
                };
                let request_audit =
                    request_audit_at_tx(transaction, &store.conversation_id, &request_id, cut)?;
                let call_audit =
                    call_audit_at_tx(transaction, &store.conversation_id, &call_id, cut)?
                        .ok_or_else(|| {
                            ConversationStoreError::InvalidReference(
                                "existing auxiliary Call is missing from its audit index".into(),
                            )
                        })?;
                return Ok(AuxiliarySettlementCommit {
                    disposition: AuxiliaryCommitDisposition::IdempotentReplay,
                    request: request_audit,
                    call: call_audit,
                    request_terminal: Some(stored_request),
                    call_settled: stored_call,
                });
            }
            if request.terminal_sequence.is_some() || call.settled_sequence.is_some() {
                return Err(ConversationStoreError::TerminalViolation(format!(
                    "auxiliary request {request_id} has a partial settlement"
                )));
            }
            let persisted_request = persist_event_tx(
                &store.conn.event_guard,
                transaction,
                &store.conversation_id,
                request_terminal,
            )?;
            let persisted_call = persist_event_tx(
                &store.conn.event_guard,
                transaction,
                &store.conversation_id,
                call_settled,
            )?;
            let cut = AuxiliaryAuditCut {
                journal: persisted_call.event.sequence,
            };
            let request_audit =
                request_audit_at_tx(transaction, &store.conversation_id, &request_id, cut)?
                    .ok_or_else(|| {
                        ConversationStoreError::InvalidReference(
                            "committed auxiliary request is missing from its audit index".into(),
                        )
                    })?;
            let call_audit = call_audit_at_tx(transaction, &store.conversation_id, &call_id, cut)?
                .ok_or_else(|| {
                ConversationStoreError::InvalidReference(
                    "committed auxiliary Call is missing from its audit index".into(),
                )
            })?;
            audit_fact_bytes(
                AuxiliaryAuditFact::RequestSettled(request_audit.clone()),
                persisted_request.event.sequence,
            )?;
            audit_fact_bytes(
                AuxiliaryAuditFact::CallSettled(call_audit.clone()),
                persisted_call.event.sequence,
            )?;
            Ok(AuxiliarySettlementCommit {
                disposition: AuxiliaryCommitDisposition::NewlyCommitted,
                request: Some(request_audit),
                call: call_audit,
                request_terminal: Some(persisted_request.event),
                call_settled: persisted_call.event,
            })
        })
    }

    pub fn commit_auxiliary_call_settlement(
        &self,
        call_settled: RuntimeEventEnvelope,
    ) -> Result<AuxiliarySettlementCommit, AuxiliaryWriteFailure> {
        validate_terminal_envelope_shape(&call_settled, &self.conversation_id, true)
            .map_err(AuxiliaryWriteFailure::known)?;
        let RuntimeEvent::AuxiliaryCallSettled {
            call_id,
            request_evidence,
            ..
        } = &call_settled.event
        else {
            return Err(AuxiliaryWriteFailure::known(
                ConversationStoreError::InvalidReference(
                    "Call-only settlement requires AuxiliaryCallSettled".into(),
                ),
            ));
        };
        if request_evidence.is_some() {
            return Err(AuxiliaryWriteFailure::known(
                ConversationStoreError::InvalidReference(
                    "Call-only settlement cannot carry request evidence".into(),
                ),
            ));
        }
        let settled_call_id = call_id.clone();
        let store = self.clone();
        self.run_auxiliary_write(move |transaction| {
            let call = call_row_tx(transaction, &settled_call_id)?.ok_or_else(|| {
                ConversationStoreError::InvalidReference(format!(
                    "auxiliary Call {settled_call_id} settled without a start"
                ))
            })?;
            if super::open_request_query(transaction, &store.conversation_id, &settled_call_id)?
                .is_some()
            {
                return Err(ConversationStoreError::InvalidReference(
                    "Call-only reconciliation requires no open auxiliary request".into(),
                ));
            }
            if let Some(sequence) = call.settled_sequence {
                let stored = event_at_connection(transaction, sequence)?.ok_or_else(|| {
                    ConversationStoreError::InvalidReference(
                        "auxiliary Call settlement index has no Journal fact".into(),
                    )
                })?;
                if !same_terminal_envelope(&stored, &call_settled) {
                    return Err(ConversationStoreError::InvalidReference(format!(
                        "auxiliary Call {settled_call_id} was retried with a conflicting settlement"
                    )));
                }
                let cut = AuxiliaryAuditCut {
                    journal: journal_prefix(transaction)?,
                };
                let call =
                    call_audit_at_tx(transaction, &store.conversation_id, &settled_call_id, cut)?
                        .ok_or_else(|| {
                        ConversationStoreError::InvalidReference(
                            "existing auxiliary Call is missing from its audit index".into(),
                        )
                    })?;
                return Ok(AuxiliarySettlementCommit {
                    disposition: AuxiliaryCommitDisposition::IdempotentReplay,
                    request: None,
                    call,
                    request_terminal: None,
                    call_settled: stored,
                });
            }
            let persisted = persist_event_tx(
                &store.conn.event_guard,
                transaction,
                &store.conversation_id,
                call_settled,
            )?;

            let cut = AuxiliaryAuditCut {
                journal: persisted.event.sequence,
            };
            let call =
                call_audit_at_tx(transaction, &store.conversation_id, &settled_call_id, cut)?
                    .ok_or_else(|| {
                        ConversationStoreError::InvalidReference(
                            "committed auxiliary Call is missing from its audit index".into(),
                        )
                    })?;
            audit_fact_bytes(
                AuxiliaryAuditFact::CallSettled(call.clone()),
                persisted.event.sequence,
            )?;
            Ok(AuxiliarySettlementCommit {
                disposition: AuxiliaryCommitDisposition::NewlyCommitted,
                request: None,
                call,
                request_terminal: None,
                call_settled: persisted.event,
            })
        })
    }
}

pub fn settlement_ids(
    request_terminal: &RuntimeEventEnvelope,
    call_settled: &RuntimeEventEnvelope,
) -> Result<(RequestId, AuxiliaryCallId), ConversationStoreError> {
    let (RuntimeEvent::ModelRequestCompleted { request_id, .. }
    | RuntimeEvent::ModelRequestFailed { request_id, .. }) = &request_terminal.event
    else {
        return Err(ConversationStoreError::InvalidReference(
            "auxiliary settlement requires a request terminal".into(),
        ));
    };
    let RuntimeEvent::AuxiliaryCallSettled { call_id, .. } = &call_settled.event else {
        return Err(ConversationStoreError::InvalidReference(
            "auxiliary settlement requires a Call terminal".into(),
        ));
    };
    Ok((request_id.clone(), call_id.clone()))
}

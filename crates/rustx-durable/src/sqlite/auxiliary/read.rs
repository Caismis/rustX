//! Derived auxiliary reads over the Journal and Call tasks.

use super::super::sqlite_error;

use super::{
    AUXILIARY_AUDIT_PAGE_LIMIT_MAX, AUXILIARY_AUDIT_RECORD_ENCODED_MAX, AuxiliaryAuditCut,
    AuxiliaryAuditFact, AuxiliaryAuditPage, AuxiliaryAuditRecord, AuxiliaryCallAudit,
    AuxiliaryCallId, AuxiliaryCallStart, AuxiliaryRequestAudit, AuxiliaryRequestEvidence,
    AuxiliaryRequestStart, AuxiliaryRequestTerminal, Connection, ConversationId,
    ConversationStoreError, ModelRequestOwner, OptionalExtension, RequestId, RequestRow,
    RuntimeEvent, RuntimeEventEnvelope, SqliteConversationStore, Transaction, audit_fact_row,
    bounded_encoded_len, call_outcome_for_terminal, call_row_query, call_started_event_id,
    event_at_connection, journal_prefix, open_request_query, owner_row_query, params,
    request_row_query, request_start_matches, require_audit_fact, seq_to_i64, sequence_from_i64,
    storage, terminal_kind, validate_call_start_input, validate_owner_row_tx,
    validate_request_evidence, validate_request_start_input, validate_request_terminal_for_row,
    validate_terminal_envelope_shape,
};

pub fn has_call_journal_fact_through_tx(
    transaction: &Transaction<'_>,
    call_id: &AuxiliaryCallId,
    through: u64,
) -> Result<bool, ConversationStoreError> {
    transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM entries INDEXED BY entries_journal_auxiliary_call_id_kind_idx
               WHERE conversation_id=rustx_conversation_row() AND event_call_id=?1
                 AND event_kind IN
                     ('auxiliary_call_started','auxiliary_call_settled','auxiliary_retry_scheduled')
                 AND wire_sequence<=?2
             )",
            params![call_id.as_str(), seq_to_i64(through)?],
            |row| row.get(0),
        )
        .map_err(|error| sqlite_error(&error, format!("auxiliary Call Journal probe: {error}")))
}

pub fn has_call_journal_fact_tx(
    transaction: &Transaction<'_>,
    call_id: &AuxiliaryCallId,
) -> Result<bool, ConversationStoreError> {
    has_call_journal_fact_through_tx(transaction, call_id, journal_prefix(transaction)?)
}

pub fn has_request_journal_fact_through_tx(
    transaction: &Transaction<'_>,
    request_id: &RequestId,
    through: u64,
) -> Result<bool, ConversationStoreError> {
    transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM entries INDEXED BY entries_journal_request_id_kind_idx
               WHERE conversation_id=rustx_conversation_row() AND event_request_id=?1
                 AND wire_sequence<=?2
             )",
            params![request_id.as_str(), seq_to_i64(through)?],
            |row| row.get(0),
        )
        .map_err(|error| sqlite_error(&error, format!("auxiliary request Journal probe: {error}")))
}

pub fn has_request_terminal_journal_tx(
    transaction: &Transaction<'_>,
    request_id: &RequestId,
) -> Result<bool, ConversationStoreError> {
    transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM entries INDEXED BY entries_journal_request_id_kind_idx
               WHERE conversation_id=rustx_conversation_row() AND event_request_id=?1
                 AND event_kind IN
                     ('model_request_completed','model_request_failed')
             )",
            [request_id.as_str()],
            |row| row.get(0),
        )
        .map_err(|error| sqlite_error(&error, format!("auxiliary request terminal probe: {error}")))
}

pub fn has_call_settlement_journal_tx(
    transaction: &Transaction<'_>,
    call_id: &AuxiliaryCallId,
) -> Result<bool, ConversationStoreError> {
    transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM entries INDEXED BY entries_journal_auxiliary_call_id_kind_idx
               WHERE conversation_id=rustx_conversation_row() AND event_call_id=?1
                 AND event_kind='auxiliary_call_settled'
             )",
            [call_id.as_str()],
            |row| row.get(0),
        )
        .map_err(|error| sqlite_error(&error, format!("auxiliary Call settlement probe: {error}")))
}

#[allow(clippy::too_many_lines)]
pub fn call_audit_at_tx(
    connection: &Connection,
    conversation_id: &ConversationId,
    call_id: &AuxiliaryCallId,
    cut: AuxiliaryAuditCut,
) -> Result<Option<AuxiliaryCallAudit>, ConversationStoreError> {
    let Some(call) = call_row_query(connection, call_id)? else {
        return Ok(None);
    };
    if call.started_sequence > cut.journal {
        return Ok(None);
    }
    let start = event_at_connection(connection, call.started_sequence)?.ok_or_else(|| {
        ConversationStoreError::InvalidReference("auxiliary Call index has no start event".into())
    })?;
    if start.conversation_id != *conversation_id || start.event_id != call_started_event_id(call_id)
    {
        return Err(ConversationStoreError::InvalidReference(
            "auxiliary Call start belongs to a foreign or noncanonical event".into(),
        ));
    }
    let (
        purpose,
        trigger,
        business_source,
        input,
        semantic_input_fingerprint,
        invocation_fingerprint,
        selected_message_ids,
    ) = match &start.event {
        RuntimeEvent::AuxiliaryCallStarted {
            call_id: event_call,
            purpose,
            trigger,
            business_source,
            input,
            semantic_input_fingerprint,
            invocation_fingerprint,
            selected_message_ids,
        } if event_call == call_id => (
            purpose.clone(),
            trigger.clone(),
            business_source.clone(),
            input.clone(),
            semantic_input_fingerprint.clone(),
            invocation_fingerprint.clone(),
            selected_message_ids.clone(),
        ),
        _ => {
            return Err(ConversationStoreError::InvalidReference(
                "auxiliary Call index names a non-Call-start event".into(),
            ));
        }
    };
    let start_projection = AuxiliaryCallStart {
        call_id: call_id.clone(),
        purpose: purpose.clone(),
        trigger: trigger.clone(),
        business_source: business_source.clone(),
        input: input.clone(),
        semantic_input_fingerprint: semantic_input_fingerprint.clone(),
        invocation_fingerprint: invocation_fingerprint.clone(),
        selected_message_ids: selected_message_ids.clone(),
    };
    validate_call_start_input(&start_projection)?;
    super::sources::verify(connection, &start_projection)?;
    require_audit_fact(
        connection,
        call.started_sequence,
        "call_started",
        call_id,
        None,
        None,
    )?;

    let settled_visible = call
        .settled_sequence
        .filter(|sequence| *sequence <= cut.journal);
    let settlement_facts = connection
        .prepare_cached(
            "SELECT wire_sequence FROM entries INDEXED BY entries_journal_auxiliary_call_id_kind_idx
         WHERE conversation_id=rustx_conversation_row() AND event_call_id=?1
           AND event_kind='auxiliary_call_settled'
           AND wire_sequence<=?2 ORDER BY wire_sequence LIMIT 2",
        )
        .map_err(|error| sqlite_error(&error, error.to_string()))?
        .query_map(params![call_id.as_str(), seq_to_i64(cut.journal)?], |row| {
            row.get::<_, i64>(0)
        })
        .map_err(|error| sqlite_error(&error, error.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    if settlement_facts.len() > 1
        || settlement_facts
            .first()
            .copied()
            .map(sequence_from_i64)
            .transpose()?
            != settled_visible
    {
        return Err(ConversationStoreError::InvalidReference(
            "auxiliary Call settlement index disagrees with its captured Journal facts".into(),
        ));
    }
    let outcome = if let Some(sequence) = settled_visible {
        let settlement = event_at_connection(connection, sequence)?.ok_or_else(|| {
            ConversationStoreError::InvalidReference(
                "auxiliary Call settlement index has no event".into(),
            )
        })?;
        validate_terminal_envelope_shape(&settlement, conversation_id, false)?;
        let RuntimeEvent::AuxiliaryCallSettled {
            call_id: event_call,
            outcome: event_outcome,
            request_evidence,
        } = &settlement.event
        else {
            return Err(ConversationStoreError::InvalidReference(
                "auxiliary Call settlement index names another event kind".into(),
            ));
        };
        if event_call != call_id || call.outcome != Some(*event_outcome) {
            return Err(ConversationStoreError::InvalidReference(
                "auxiliary Call settlement index disagrees with its event".into(),
            ));
        }
        require_audit_fact(connection, sequence, "call_settled", call_id, None, None)?;
        if open_request_query(connection, conversation_id, call_id)?.is_some() {
            return Err(ConversationStoreError::InvalidReference(
                "a settled auxiliary Call cannot retain an open request".into(),
            ));
        }
        if request_evidence.is_none() {
            super::retry::validate_call_only(
                connection,
                conversation_id,
                call_id,
                *event_outcome,
                Some(sequence),
            )?;
        }
        if let Some(evidence) = request_evidence {
            let request =
                request_row_query(connection, &evidence.request_id)?.ok_or_else(|| {
                    ConversationStoreError::InvalidReference(
                        "auxiliary Call request evidence names a missing request".into(),
                    )
                })?;
            if request.call_id != *call_id {
                return Err(ConversationStoreError::InvalidReference(
                    "auxiliary Call request evidence names another Call".into(),
                ));
            }
            let terminal_sequence = request
                .terminal_sequence
                .filter(|terminal| *terminal <= cut.journal)
                .ok_or_else(|| {
                    ConversationStoreError::InvalidReference(
                        "auxiliary Call request evidence has no visible request terminal".into(),
                    )
                })?;
            if call.started_sequence >= request.started_sequence
                || request.started_sequence >= terminal_sequence
                || terminal_sequence >= sequence
            {
                return Err(ConversationStoreError::InvalidReference(
                    "auxiliary Call/request start and terminal order is invalid".into(),
                ));
            }
            let terminal =
                event_at_connection(connection, terminal_sequence)?.ok_or_else(|| {
                    ConversationStoreError::InvalidReference(
                        "auxiliary request terminal index has no Journal fact".into(),
                    )
                })?;
            validate_request_terminal_for_row(conversation_id, &request, &terminal)?;
            if !call_outcome_for_terminal(&terminal.event)
                .is_some_and(|outcomes| outcomes.contains(event_outcome))
            {
                return Err(ConversationStoreError::InvalidReference(
                    "auxiliary Call outcome disagrees with its request terminal".into(),
                ));
            }
            require_audit_fact(
                connection,
                terminal_sequence,
                "request_settled",
                call_id,
                Some(&request.request_id),
                Some(request.ordinal),
            )?;
            let owner = owner_row_query(connection, &request.request_id)?.ok_or_else(|| {
                ConversationStoreError::InvalidReference(
                    "auxiliary request terminal has no owner index".into(),
                )
            })?;
            validate_owner_row_tx(connection, conversation_id, &request.request_id, &owner)?;
            if owner.start_sequence != request.started_sequence
                || owner.terminal_sequence != Some(terminal_sequence)
                || owner.terminal_kind != terminal_kind(&terminal.event)
            {
                return Err(ConversationStoreError::InvalidReference(
                    "auxiliary request owner and request rows disagree".into(),
                ));
            }
            validate_request_evidence(evidence, &terminal)?;
        }
        Some(*event_outcome)
    } else {
        None
    };
    if (call.settled_sequence.is_some() && call.outcome.is_none())
        || (call.settled_sequence.is_none() && call.outcome.is_some())
    {
        return Err(ConversationStoreError::InvalidReference(
            "auxiliary Call settlement sequence/outcome pair is incomplete".into(),
        ));
    }
    Ok(Some(AuxiliaryCallAudit {
        call_id: call_id.clone(),
        purpose,
        trigger,
        business_source,
        input,
        semantic_input_fingerprint,
        invocation_fingerprint,
        selected_message_ids,
        started_sequence: call.started_sequence,
        settled_sequence: settled_visible,
        outcome,
    }))
}

pub fn request_evidence_at_tx(
    connection: &Connection,
    conversation_id: &ConversationId,
    request: &RequestRow,
    cut: AuxiliaryAuditCut,
    request_terminal: Option<&RuntimeEventEnvelope>,
) -> Result<Option<AuxiliaryRequestEvidence>, ConversationStoreError> {
    if let Some(evidence) =
        super::retry::request_evidence(connection, conversation_id, request, cut, request_terminal)?
    {
        return Ok(Some(evidence));
    }
    let Some(call) = call_row_query(connection, &request.call_id)? else {
        return Err(ConversationStoreError::InvalidReference(
            "auxiliary request has no Call index".into(),
        ));
    };
    let Some(sequence) = call
        .settled_sequence
        .filter(|sequence| *sequence <= cut.journal)
    else {
        return Ok(None);
    };
    let settlement = event_at_connection(connection, sequence)?.ok_or_else(|| {
        ConversationStoreError::InvalidReference(
            "auxiliary Call settlement index has no Journal event".into(),
        )
    })?;
    validate_terminal_envelope_shape(&settlement, conversation_id, false)?;
    let RuntimeEvent::AuxiliaryCallSettled {
        call_id,
        outcome,
        request_evidence,
        ..
    } = &settlement.event
    else {
        return Err(ConversationStoreError::InvalidReference(
            "auxiliary Call settlement index names a non-settlement event".into(),
        ));
    };
    if call_id != &request.call_id {
        return Err(ConversationStoreError::InvalidReference(
            "auxiliary request and Call settlement name different Calls".into(),
        ));
    }
    if call.outcome != Some(*outcome) {
        return Err(ConversationStoreError::InvalidReference(
            "auxiliary Call settlement index disagrees with its outcome".into(),
        ));
    }
    require_audit_fact(connection, sequence, "call_settled", call_id, None, None)?;
    let Some(evidence) = request_evidence else {
        return Ok(None);
    };
    if evidence.request_id != request.request_id {
        return Ok(None);
    }
    let terminal = request_terminal.ok_or_else(|| {
        ConversationStoreError::InvalidReference(
            "auxiliary Call carries request evidence while its request has no terminal".into(),
        )
    })?;
    if !call_outcome_for_terminal(&terminal.event)
        .is_some_and(|outcomes| outcomes.contains(outcome))
    {
        return Err(ConversationStoreError::InvalidReference(
            "auxiliary Call outcome disagrees with its request terminal".into(),
        ));
    }
    validate_request_evidence(evidence, terminal)?;
    Ok(Some(evidence.clone()))
}

#[cfg(any(test, feature = "test-hooks"))]
type AfterRequestRowReadHook = std::cell::RefCell<Option<(RequestId, Box<dyn FnOnce()>)>>;

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static AFTER_REQUEST_ROW_READ: AfterRequestRowReadHook =
        const { std::cell::RefCell::new(None) };
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn install_after_request_row_read_hook(request_id: RequestId, hook: impl FnOnce() + 'static) {
    AFTER_REQUEST_ROW_READ.with(|slot| {
        assert!(
            slot.borrow().is_none(),
            "a request-row read hook is already installed on this thread"
        );
        *slot.borrow_mut() = Some((request_id, Box::new(hook)));
    });
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn after_request_row_read(request_id: &RequestId) {
    let hook = AFTER_REQUEST_ROW_READ.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot
            .as_ref()
            .is_some_and(|(installed_request_id, _)| installed_request_id == request_id)
        {
            slot.take().map(|(_, hook)| hook)
        } else {
            None
        }
    });
    if let Some(hook) = hook {
        hook();
    }
}

#[allow(clippy::too_many_lines)]
pub fn request_audit_at_tx(
    connection: &Connection,
    conversation_id: &ConversationId,
    request_id: &RequestId,
    cut: AuxiliaryAuditCut,
) -> Result<Option<AuxiliaryRequestAudit>, ConversationStoreError> {
    let request = request_row_query(connection, request_id)?;
    let Some(request) = request else {
        return Ok(None);
    };
    if request.started_sequence > cut.journal {
        return Ok(None);
    }
    #[cfg(any(test, feature = "test-hooks"))]
    after_request_row_read(request_id);
    let call =
        call_audit_at_tx(connection, conversation_id, &request.call_id, cut)?.ok_or_else(|| {
            ConversationStoreError::InvalidReference(
                "auxiliary request has no visible Call authority".into(),
            )
        })?;
    if call.started_sequence >= request.started_sequence {
        return Err(ConversationStoreError::InvalidReference(
            "auxiliary request start does not follow its Call start".into(),
        ));
    }
    let start = event_at_connection(connection, request.started_sequence)?.ok_or_else(|| {
        ConversationStoreError::InvalidReference(
            "auxiliary request index has no start event".into(),
        )
    })?;
    let start_input = AuxiliaryRequestStart {
        call_id: request.call_id.clone(),
        ordinal: request.ordinal,
        request_id: request.request_id.clone(),
        model: request.model.clone(),
        invocation: request.invocation.clone(),
    };
    validate_request_start_input(&start_input)?;
    if request.ordinal > 0 {
        let first = super::rows::first_call_request(connection, conversation_id, &request.call_id)?
            .ok_or_else(|| {
                ConversationStoreError::InvalidReference(
                    "auxiliary retry lacks its original request identity".into(),
                )
            })?;
        if first.started_sequence >= request.started_sequence
            || first.model != request.model
            || first.invocation != request.invocation
        {
            return Err(ConversationStoreError::InvalidReference(
                "auxiliary retry changed its frozen model binding".into(),
            ));
        }
    }
    if start.conversation_id != *conversation_id || !request_start_matches(&start, &start_input) {
        return Err(ConversationStoreError::InvalidReference(
            "auxiliary request index disagrees with its start event".into(),
        ));
    }
    let owner = owner_row_query(connection, request_id)?.ok_or_else(|| {
        ConversationStoreError::InvalidReference(
            "auxiliary request has no authoritative owner index".into(),
        )
    })?;
    validate_owner_row_tx(connection, conversation_id, request_id, &owner)?;
    if owner.owner
        != (ModelRequestOwner::Auxiliary {
            call_id: request.call_id.clone(),
            ordinal: request.ordinal,
        })
        || owner.start_sequence != request.started_sequence
        || owner.terminal_sequence != request.terminal_sequence
        || owner.terminal_kind
            != request.terminal_kind.map(|kind| match kind {
                AuxiliaryRequestTerminal::Completed => "completed",
                AuxiliaryRequestTerminal::Failed => "failed",
            })
    {
        return Err(ConversationStoreError::InvalidReference(
            "auxiliary request owner and request rows disagree".into(),
        ));
    }
    require_audit_fact(
        connection,
        request.started_sequence,
        "request_started",
        &request.call_id,
        Some(request_id),
        Some(request.ordinal),
    )?;

    let terminal_sequence = request
        .terminal_sequence
        .filter(|sequence| *sequence <= cut.journal);
    let mut request_terminal_event = None;
    let mut local_terminal = None;
    let mut normalized_failure_kind = None;
    let mut generation = None;
    let mut usage = None;
    if let Some(sequence) = terminal_sequence {
        let terminal = event_at_connection(connection, sequence)?.ok_or_else(|| {
            ConversationStoreError::InvalidReference(
                "auxiliary request terminal index has no Journal event".into(),
            )
        })?;
        validate_request_terminal_for_row(conversation_id, &request, &terminal)?;
        match &terminal.event {
            RuntimeEvent::ModelRequestCompleted {
                owner: ModelRequestOwner::Auxiliary { call_id, ordinal },
                request_id: event_request_id,
                usage: event_usage,
                generation: event_generation,
                ..
            } if call_id == &request.call_id
                && *ordinal == request.ordinal
                && event_request_id == request_id =>
            {
                local_terminal = Some(AuxiliaryRequestTerminal::Completed);
                generation = *event_generation;
                usage.clone_from(event_usage);
            }
            RuntimeEvent::ModelRequestFailed {
                owner: ModelRequestOwner::Auxiliary { call_id, ordinal },
                request_id: event_request_id,
                error,
                usage: event_usage,
                generation: event_generation,
            } if call_id == &request.call_id
                && *ordinal == request.ordinal
                && event_request_id == request_id =>
            {
                local_terminal = Some(AuxiliaryRequestTerminal::Failed);
                normalized_failure_kind = Some(error.kind.clone());
                generation = *event_generation;
                usage.clone_from(event_usage);
            }
            _ => {
                return Err(ConversationStoreError::InvalidReference(
                    "auxiliary request terminal disagrees with its start owner".into(),
                ));
            }
        }
        require_audit_fact(
            connection,
            sequence,
            "request_settled",
            &request.call_id,
            Some(request_id),
            Some(request.ordinal),
        )?;
        request_terminal_event = Some(terminal);
    }
    let request_evidence = request_evidence_at_tx(
        connection,
        conversation_id,
        &request,
        cut,
        request_terminal_event.as_ref(),
    )?;
    Ok(Some(AuxiliaryRequestAudit {
        call_id: request.call_id,
        ordinal: request.ordinal,
        request_id: request.request_id,
        model: request.model,
        invocation: request.invocation,
        started_sequence: request.started_sequence,
        terminal_sequence,
        local_terminal,
        normalized_failure_kind,
        generation,
        usage,
        request_evidence,
    }))
}

macro_rules! audit_events {
    () => {
        "((event_kind IN ('model_request_started','model_request_completed','model_request_failed')
            AND event_owner_kind='auxiliary')
          OR event_kind IN ('auxiliary_call_started','auxiliary_call_settled','auxiliary_retry_scheduled'))"
    };
}

pub const AUXILIARY_CALL_REQUESTS_SQL: &str =
    "SELECT wire_sequence,event_request_id,event_json->>'$.event.owner.ordinal' FROM entries
     INDEXED BY entries_journal_auxiliary_call_id_kind_idx
     WHERE conversation_id=rustx_conversation_row() AND event_call_id=?1 AND wire_sequence>?2 AND wire_sequence<=?3
       AND event_kind='model_request_started' AND event_owner_kind='auxiliary'
     ORDER BY wire_sequence LIMIT ?4";

pub fn audit_total_at_connection(
    connection: &Connection,
    cut: AuxiliaryAuditCut,
) -> Result<u64, ConversationStoreError> {
    if cut.journal > journal_prefix(connection)? {
        return Err(ConversationStoreError::InvalidReference(
            "auxiliary audit cut is in the future".into(),
        ));
    }
    connection
        .query_row(
            concat!(
                "SELECT count(*) FROM entries INDEXED BY entries_journal_auxiliary_audit_idx
                 WHERE conversation_id=rustx_conversation_row() AND wire_sequence<=?1 AND ",
                audit_events!()
            ),
            [seq_to_i64(cut.journal)?],
            |row| row.get(0),
        )
        .map_err(|error| sqlite_error(&error, format!("auxiliary audit total: {error}")))
}

pub fn audit_record_bytes(record: &AuxiliaryAuditRecord) -> Result<(), ConversationStoreError> {
    bounded_encoded_len(
        record,
        AUXILIARY_AUDIT_RECORD_ENCODED_MAX,
        "auxiliary audit record",
    )?;
    Ok(())
}

pub fn audit_fact_bytes(
    fact: AuxiliaryAuditFact,
    journal_sequence: u64,
) -> Result<(), ConversationStoreError> {
    audit_record_bytes(&AuxiliaryAuditRecord {
        audit_offset: u64::MAX,
        journal_sequence,
        fact,
    })
}

impl SqliteConversationStore {
    pub fn auxiliary_audit_cut(&self) -> Result<AuxiliaryAuditCut, ConversationStoreError> {
        let connection = self.lock()?;
        Ok(AuxiliaryAuditCut {
            journal: journal_prefix(&connection)?,
        })
    }

    pub fn auxiliary_audit_total(
        &self,
        cut: AuxiliaryAuditCut,
    ) -> Result<u64, ConversationStoreError> {
        let connection = self.lock()?;
        audit_total_at_connection(&connection, cut)
    }

    #[allow(clippy::too_many_lines)]
    pub fn read_auxiliary_audit(
        &self,
        cut: AuxiliaryAuditCut,
        after_offset: Option<u64>,
        limit: usize,
    ) -> Result<AuxiliaryAuditPage, ConversationStoreError> {
        if limit == 0 || limit > AUXILIARY_AUDIT_PAGE_LIMIT_MAX {
            return Err(ConversationStoreError::InvalidReference(format!(
                "auxiliary audit limit must be 1..={AUXILIARY_AUDIT_PAGE_LIMIT_MAX}"
            )));
        }
        let mut connection = self.lock()?;
        let transaction = connection.transaction().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("auxiliary audit snapshot: {error}"))
        })?;
        // Pin one WAL snapshot for the cut, cursor and related authority rows.
        let total = audit_total_at_connection(&transaction, cut)?;
        let after = after_offset.unwrap_or(0);
        if after > total {
            return Err(ConversationStoreError::InvalidReference(
                "auxiliary audit offset is after its captured cut".into(),
            ));
        }
        let mut statement = transaction
            .prepare_cached(concat!(
                "SELECT wire_sequence FROM entries INDEXED BY entries_journal_auxiliary_audit_idx
             WHERE conversation_id=rustx_conversation_row() AND wire_sequence<=?1 AND ",
                audit_events!(),
                " ORDER BY wire_sequence LIMIT ?2 OFFSET ?3",
            ))
            .map_err(|error| storage(format!("auxiliary audit page query: {error}")))?;
        let sequences = statement
            .query_map(
                params![seq_to_i64(cut.journal)?, limit + 1, seq_to_i64(after)?],
                |row| row.get::<_, u64>(0),
            )
            .map_err(|error| storage(format!("auxiliary audit page rows: {error}")))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| storage(format!("auxiliary audit page sequence: {error}")))?;
        let has_more = sequences.len() > limit;
        let mut records = Vec::with_capacity(sequences.len().min(limit));
        for (index, sequence) in sequences.into_iter().take(limit).enumerate() {
            let row = audit_fact_row(&transaction, sequence)?.ok_or_else(|| {
                ConversationStoreError::InvalidReference(
                    "auxiliary audit fact has no Journal event".into(),
                )
            })?;
            let fact = match row.kind {
                "call_started" => AuxiliaryAuditFact::CallStarted(
                    call_audit_at_tx(&transaction, &self.conversation_id, &row.call_id, cut)?
                        .ok_or_else(|| {
                            ConversationStoreError::InvalidReference(
                                "auxiliary Call start fact has no audit row".into(),
                            )
                        })?,
                ),
                "call_settled" => AuxiliaryAuditFact::CallSettled(
                    call_audit_at_tx(&transaction, &self.conversation_id, &row.call_id, cut)?
                        .ok_or_else(|| {
                            ConversationStoreError::InvalidReference(
                                "auxiliary Call settlement fact has no audit row".into(),
                            )
                        })?,
                ),
                "request_started" | "request_settled" | "retry_scheduled" => {
                    let request_id = row.request_id.as_ref().ok_or_else(|| {
                        ConversationStoreError::InvalidReference(
                            "auxiliary request audit fact has no RequestId".into(),
                        )
                    })?;
                    let audit =
                        request_audit_at_tx(&transaction, &self.conversation_id, request_id, cut)?
                            .ok_or_else(|| {
                                ConversationStoreError::InvalidReference(
                                    "auxiliary request audit fact has no request row".into(),
                                )
                            })?;
                    if row.ordinal != Some(audit.ordinal) {
                        return Err(ConversationStoreError::InvalidReference(
                            "auxiliary audit ordinal disagrees with its request".into(),
                        ));
                    }
                    if row.kind == "request_started" {
                        AuxiliaryAuditFact::RequestStarted(audit)
                    } else if row.kind == "retry_scheduled" {
                        AuxiliaryAuditFact::RetryScheduled(audit)
                    } else {
                        AuxiliaryAuditFact::RequestSettled(audit)
                    }
                }
                _ => {
                    return Err(ConversationStoreError::InvalidReference(
                        "unknown auxiliary audit fact kind".into(),
                    ));
                }
            };
            let record = AuxiliaryAuditRecord {
                audit_offset: after + index as u64 + 1,
                journal_sequence: row.sequence,
                fact,
            };
            audit_record_bytes(&record)?;
            records.push(record);
        }
        let next_offset = if has_more {
            Some(records.last().expect("nonempty page").audit_offset)
        } else {
            None
        };
        Ok(AuxiliaryAuditPage {
            cut,
            total,
            records,
            next_offset,
        })
    }

    pub fn load_auxiliary_submission(
        &self,
        correlation: &str,
    ) -> Result<Option<AuxiliaryCallAudit>, ConversationStoreError> {
        if correlation.is_empty() || correlation.len() > 128 {
            return Err(ConversationStoreError::InvalidReference(
                "invalid auxiliary correlation".into(),
            ));
        }
        let mut connection = self.lock()?;
        #[cfg(any(test, feature = "test-hooks"))]
        {
            let hook = lookup_hooks().lock().unwrap().remove(correlation);
            if let Some(hook) = hook {
                hook();
            }
        }

        let transaction = connection
            .transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let call: Option<String> = transaction.query_row(
            "SELECT event_call_id FROM entries INDEXED BY entries_journal_auxiliary_submission_idx WHERE conversation_id=rustx_conversation_row() AND event_kind='auxiliary_call_started' AND json_extract(event_json,'$.event.business_source.kind')='submission' AND json_extract(event_json,'$.event.business_source.identity.correlation')=?1",
            [correlation], |row| row.get(0),
        ).optional().map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
        let Some(call) = call else {
            return Ok(None);
        };
        let call =
            AuxiliaryCallId::parse(call).map_err(ConversationStoreError::InvalidReference)?;
        call_audit_at_tx(
            &transaction,
            &self.conversation_id,
            &call,
            AuxiliaryAuditCut {
                journal: journal_prefix(&transaction)?,
            },
        )?
        .map_or_else(
            || {
                Err(ConversationStoreError::InvalidReference(
                    "submission has no local Call index".into(),
                ))
            },
            |call| Ok(Some(call)),
        )
    }

    pub fn load_auxiliary_call(
        &self,
        call_id: &AuxiliaryCallId,
        cut: AuxiliaryAuditCut,
    ) -> Result<Option<AuxiliaryCallAudit>, ConversationStoreError> {
        let connection = self.lock()?;
        let current = journal_prefix(&connection)?;
        if cut.journal > current {
            return Err(ConversationStoreError::InvalidReference(
                "auxiliary audit cut is in the future".into(),
            ));
        }
        let audit = call_audit_at_tx(&connection, &self.conversation_id, call_id, cut)?;
        if audit.is_none() {
            let transaction = connection.unchecked_transaction().map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("auxiliary Call audit probe: {error}"))
            })?;
            if has_call_journal_fact_through_tx(&transaction, call_id, cut.journal)? {
                return Err(ConversationStoreError::InvalidReference(format!(
                    "auxiliary Call {call_id} has Journal evidence without its audit index"
                )));
            }
        }
        Ok(audit)
    }

    #[allow(clippy::too_many_lines)]
    pub fn read_auxiliary_call_requests(
        &self,
        call_id: &AuxiliaryCallId,
        cut: AuxiliaryAuditCut,
        after_started_sequence: Option<u64>,
        limit: usize,
    ) -> Result<Vec<AuxiliaryRequestAudit>, ConversationStoreError> {
        if !(1..=AUXILIARY_AUDIT_PAGE_LIMIT_MAX).contains(&limit) {
            return Err(ConversationStoreError::InvalidReference(format!(
                "auxiliary Call request limit must be 1..={AUXILIARY_AUDIT_PAGE_LIMIT_MAX}"
            )));
        }
        let mut connection = self.lock()?;
        let transaction = connection.transaction().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("auxiliary Call request snapshot: {error}"))
        })?;
        if cut.journal > journal_prefix(&transaction)? {
            return Err(ConversationStoreError::InvalidReference(
                "auxiliary audit cut is in the future".into(),
            ));
        }
        if after_started_sequence.is_some_and(|after| after == 0 || after > cut.journal) {
            return Err(ConversationStoreError::InvalidReference(
                "auxiliary Call request cursor is outside its captured cut".into(),
            ));
        }
        let call = call_audit_at_tx(&transaction, &self.conversation_id, call_id, cut)?;
        if call.is_none() {
            if after_started_sequence.is_some()
                || has_call_journal_fact_through_tx(&transaction, call_id, cut.journal)?
            {
                return Err(ConversationStoreError::InvalidReference(
                    "auxiliary Call request lookup has no visible Call authority".into(),
                ));
            }
            return Ok(Vec::new());
        }
        let mut next_ordinal = Some(0_u32);
        if let Some(after) = after_started_sequence {
            let anchor = audit_fact_row(&transaction, after)?.ok_or_else(|| {
                ConversationStoreError::InvalidReference(
                    "auxiliary Call request cursor has no audit fact".into(),
                )
            })?;
            if anchor.kind != "request_started" || anchor.call_id != *call_id {
                return Err(ConversationStoreError::InvalidReference(
                    "auxiliary Call request cursor must name this Call's request start".into(),
                ));
            }
            let request_id = anchor.request_id.as_ref().ok_or_else(|| {
                ConversationStoreError::InvalidReference(
                    "auxiliary Call request cursor has no request identity".into(),
                )
            })?;
            let request =
                request_audit_at_tx(&transaction, &self.conversation_id, request_id, cut)?
                    .ok_or_else(|| {
                        ConversationStoreError::InvalidReference(
                            "auxiliary Call request cursor has no visible request authority".into(),
                        )
                    })?;
            if request.call_id != *call_id
                || request.started_sequence != after
                || Some(request.ordinal) != anchor.ordinal
            {
                return Err(ConversationStoreError::InvalidReference(
                    "auxiliary Call request cursor disagrees with its request".into(),
                ));
            }
            next_ordinal = request.ordinal.checked_add(1);
        }
        let rows = transaction
            .prepare_cached(AUXILIARY_CALL_REQUESTS_SQL)
            .map_err(|error| {
                crate::sqlite::sqlite_error(
                    &error,
                    format!("auxiliary Call request lookup: {error}"),
                )
            })?
            .query_map(
                params![
                    call_id.as_str(),
                    seq_to_i64(after_started_sequence.unwrap_or(0))?,
                    seq_to_i64(cut.journal)?,
                    i64::try_from(limit)
                        .map_err(|_| storage("auxiliary request limit overflow"))?,
                ],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, u32>(2)?,
                    ))
                },
            )
            .map_err(|error| {
                crate::sqlite::sqlite_error(
                    &error,
                    format!("auxiliary Call request query: {error}"),
                )
            })?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| storage(format!("auxiliary Call request row: {error}")))?;
        let mut requests = Vec::with_capacity(rows.len());
        for (sequence, request_id, ordinal) in rows {
            let request = request_audit_at_tx(
                &transaction,
                &self.conversation_id,
                &RequestId::new(request_id),
                cut,
            )?
            .ok_or_else(|| {
                ConversationStoreError::InvalidReference(
                    "auxiliary Call request fact has no visible request authority".into(),
                )
            })?;
            if request.call_id != *call_id
                || request.started_sequence != sequence_from_i64(sequence)?
                || request.ordinal != ordinal
                || Some(ordinal) != next_ordinal
            {
                return Err(ConversationStoreError::InvalidReference(
                    "auxiliary Call request facts disagree with sequential request authority"
                        .into(),
                ));
            }
            bounded_encoded_len(
                &request,
                AUXILIARY_AUDIT_RECORD_ENCODED_MAX,
                "auxiliary Call request audit",
            )?;
            next_ordinal = ordinal.checked_add(1);
            requests.push(request);
        }
        if requests.len() < limit
            && let Some(ordinal) = next_ordinal
        {
            let indexed_start: Option<i64> = transaction
                .query_row(
                    "SELECT wire_sequence FROM conversation_entries WHERE event_call_id=?1 AND event_kind='model_request_started'
                       AND event_owner_kind='auxiliary' AND event_json->>'$.event.owner.ordinal'=?2
                     ORDER BY 1 LIMIT 1",
                    params![call_id.as_str(), ordinal],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| {
                    storage(format!("auxiliary Call request completeness: {error}"))
                })?;
            if indexed_start
                .map(sequence_from_i64)
                .transpose()?
                .is_some_and(|sequence| sequence <= cut.journal)
            {
                return Err(ConversationStoreError::InvalidReference(
                    "auxiliary Call request page is missing indexed request evidence".into(),
                ));
            }
        }
        Ok(requests)
    }

    pub fn load_auxiliary_request(
        &self,
        request_id: &RequestId,
        cut: AuxiliaryAuditCut,
    ) -> Result<Option<AuxiliaryRequestAudit>, ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction().map_err(|error| {
            crate::sqlite::sqlite_error(
                &error,
                format!("auxiliary request audit snapshot: {error}"),
            )
        })?;
        // The request, Call and owner rows must describe one committed state.
        if cut.journal > journal_prefix(&transaction)? {
            return Err(ConversationStoreError::InvalidReference(
                "auxiliary audit cut is in the future".into(),
            ));
        }
        let audit = request_audit_at_tx(&transaction, &self.conversation_id, request_id, cut)?;
        if audit.is_none() {
            if let Some(owner) = owner_row_query(&transaction, request_id)? {
                validate_owner_row_tx(&transaction, &self.conversation_id, request_id, &owner)?;
                if matches!(owner.owner, ModelRequestOwner::Agent { .. }) {
                    return Ok(None);
                }
                if request_row_query(&transaction, request_id)?
                    .is_some_and(|request| request.started_sequence > cut.journal)
                {
                    return Ok(None);
                }
                return Err(ConversationStoreError::InvalidReference(format!(
                    "auxiliary request {request_id} owner has no request index"
                )));
            }
            if has_request_journal_fact_through_tx(&transaction, request_id, cut.journal)? {
                return Err(ConversationStoreError::InvalidReference(format!(
                    "auxiliary request {request_id} has Journal evidence without its audit index"
                )));
            }
        }
        Ok(audit)
    }
}

#[cfg(any(test, feature = "test-hooks"))]
type LookupHook = Box<dyn FnOnce() + Send>;
#[cfg(any(test, feature = "test-hooks"))]
fn lookup_hooks() -> &'static std::sync::Mutex<std::collections::BTreeMap<String, LookupHook>> {
    static HOOKS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::BTreeMap<String, LookupHook>>,
    > = std::sync::OnceLock::new();
    HOOKS.get_or_init(std::sync::Mutex::default)
}
#[cfg(any(test, feature = "test-hooks"))]
pub fn install_lookup_hook(correlation: String, hook: LookupHook) {
    assert!(
        lookup_hooks()
            .lock()
            .unwrap()
            .insert(correlation, hook)
            .is_none()
    );
}

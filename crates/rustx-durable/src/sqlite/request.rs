//! The Request Snapshot domain and the atomic model-turn start transition.

use crate::sqlite::statements::FixedStatements;

use crate::model::snapshot::ModelRequestOwner;
use crate::sqlite::auxiliary;
use crate::sqlite::request::snapshot::has_request_journal_fact_tx;
use crate::sqlite::schema::validate_primary_request_owner_event;
use rusqlite::OptionalExtension;
pub mod configuration;
pub mod contribution;
pub(crate) mod document;
pub mod snapshot;

use self::contribution::{
    read_contribution_head, read_logical_step_progress_tx, validate_contribution_start,
    verify_contribution_start_tx, verify_frozen_contributions_tx,
};
use self::snapshot::{
    load_request_snapshot, reconstruct_snapshot_input, stored_snapshot_digest,
    validate_accepted_continuation_source, validate_snapshot_identity,
};
#[cfg(any(test, feature = "test-hooks"))]
use super::RequestStartFaultOperation;
use super::canonical::canonical_observation_batch;
use super::canonical::ledger::{
    append_message_and_surface, ensure_surface_head, load_message, load_message_tx,
    transcript_visible_message, validate_canonical_frontier,
};
pub use super::journal::{
    ValidatedRequestStart, is_terminal, persist_event_tx, persist_event_tx_deferred,
    persist_event_tx_internal,
};
use super::{
    SqliteConversationStore, nonnegative, observation_receipt, projection, reading, seq_to_i64,
    sequence_from_i64, storage,
};
use crate::model::snapshot::RequestSnapshot;
use crate::process_death;
use crate::store::request::{ModelAdmissionCommit, ModelStartCommit, StagedModelAdmission};
use crate::{
    ContributionEmissionRecord, ConversationStoreError, ModelTurnStartCommit,
    ModelTurnStartCommitDisposition, RequestSnapshotPage, RequestStore,
};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, Transaction, params};
use rustx_types::events::types::{
    EphemeralObservation, RuntimeEvent, RuntimeEventEnvelope, contribution_emission_event_id,
};
use rustx_types::message::types::MessageBlock;
use rustx_types::model::types::ModelRequest;
use rustx_types::runtime::identity::{AttemptId, ConversationId, EventId, MessageId, RequestId};
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub const SNAPSHOT_HEADERS_SQL: &str = "SELECT event_request_id,wire_sequence FROM entries INDEXED BY entries_journal_primary_request_kind_idx WHERE conversation_id=rustx_conversation_row() AND event_owner_kind='agent' AND event_kind='model_request_started' AND wire_sequence>?1 ORDER BY wire_sequence LIMIT ?2";

impl RequestStore for SqliteConversationStore {
    fn code_mode_state(&self) -> Result<Option<crate::CodeModeState>, ConversationStoreError> {
        let json: Option<String> = self.lock()?.query_row_cached(
            "SELECT record->>'$.code_mode' FROM conversations WHERE rowid=rustx_conversation_row()",
            [],
            |row| row.get(0),
        ).map_err(|error| super::sqlite_error(&error, "read Code Mode directory"))?;
        json.map(|json| super::decode(&json, "Code Mode directory"))
            .transpose()
    }

    fn load_request_owner(
        &self,
        request_id: &RequestId,
    ) -> Result<Option<ModelRequestOwner>, ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("request owner read transaction: {error}"))
        })?;
        auxiliary::load_request_owner_tx(&transaction, &self.conversation_id, request_id)
    }

    fn attempt_prompt(
        &self,
        attempt: &AttemptId,
        through: u64,
    ) -> Result<Option<MessageId>, ConversationStoreError> {
        reading::attempt_prompt(&*self.lock()?, attempt, through)
    }
    #[allow(clippy::too_many_lines)] // One atomic admission, rollback and publication of both immutable bindings.
    fn commit_model_start_with_admission(
        &self,
        context: &[MessageBlock],
        snapshot: &RequestSnapshot,
        timestamp: DateTime<Utc>,
        admission: Option<StagedModelAdmission<'_>>,
    ) -> Result<Option<ModelStartCommit>, ConversationStoreError> {
        validate_snapshot_identity(snapshot)?;
        // The one input validation rule shared by the fresh commit and the
        // idempotent retry (Issue #12, M9b): the exact ordered
        // request-scoped context the caller supplies must equal the frozen
        // `snapshot.request_context_ids` before the store chooses a path or
        // touches durable state. A fresh commit must never be able to append
        // context while persisting a snapshot whose `request_context_ids`
        // disagrees with what it just appended.
        validate_request_context(snapshot, context)?;
        validate_contribution_start(snapshot, context)?;
        let store = self.clone();
        let context = context.to_vec();
        let snapshot = snapshot.clone();
        let admission =
            admission.map(|admission| (admission.batch.clone(), admission.attempt, admission.turn));
        let result = self.write_batch_if(true, move |transaction| {
            let admission_epoch = store.conn.history_cache.capture(transaction)?;
            if document::position(transaction, &snapshot.request_id)?.is_some() {
                let mut verified =
                    verify_committed_start_tx(transaction, &store.conversation_id, &context, &snapshot)?;
                verified.verified_snapshot = Some(Box::new(snapshot));
                return Ok(Some((ModelStartCommit {
                    request: verified,
                    admission: None,
                }, None, None)));
            }
            if has_request_journal_fact_tx(transaction, &snapshot.request_id)? {
                if let Some(started) =
                    snapshot::find_request_start_event(transaction, &snapshot.request_id)?
                {
                    validate_primary_request_owner_event(transaction, &started)?;
                }
                return Err(ConversationStoreError::InvalidReference(format!(
                    "request {} has Journal evidence without its request snapshot",
                    snapshot.request_id
                )));
            }
            let mut validation = admission
                .as_ref()
                .map(|_| super::append_validation::Batch::begin(&store.conn.append_validation));
            let admission = if let Some((batch, attempt, turn)) = admission {
                let watermark = batch.watermark();
                let current = super::inbox::load_pending_until(transaction, watermark)?;
                let cut = super::compaction_resources::cut(transaction, &store.conversation_id)?;
                if batch.conversation_id() != &store.conversation_id
                    || cut.ledger.0.checked_add(batch.items().len() as u64)
                        != Some(snapshot.history_cut.ledger.0)
                    || cut.projection_activation != snapshot.history_cut.activation
                    || current.len() != batch.items().len()
                    || !current.iter().zip(batch.items()).all(|(row, selected)| {
                        row.sequence == selected.sequence
                            && row.revision == selected.revision
                            && row.message == selected.message
                    })
                {
                    return Ok(None);
                }
                let mut adopted =
                    store.adopt_pending_tx(transaction, validation.as_mut().unwrap(), watermark, None)?;
                store.observe_idle_adoption(transaction, &mut adopted);
                let events = super::attempt_start::insert(
                    &store,
                    transaction,
                    attempt,
                    turn,
                )?;
                process_death::reach("before:adopt_pending_batch");
                Some(ModelAdmissionCommit {
                    adopted,
                    events: events.into(),
                })
            } else {
                None
            };
            let projection = projection::current_checkpoint_id(transaction)?;
            if projection.as_ref() != snapshot.history_cut.checkpoint_id.as_ref() {
                return Err(ConversationStoreError::InvalidReference(
                    "actual request would start from a stale Projection Head".into(),
                ));
            }
            if snapshot.history_cut.base_frontier > snapshot.history_cut.ledger {
                return Err(ConversationStoreError::InvalidReference(
                    "invalid Request History Cut".into(),
                ));
            }
            if snapshot.identity.retry_number != 0 {
                verify_frozen_contributions_tx(transaction, &snapshot, &context)?;
            }
            // The request-scoped canonical context commits first, inside the
            // same transaction as the snapshot and the start fact: a failure
            // anywhere below rolls all of it back, so request-scoped context
            // can never become canonical without its request starting.
            let (mut persisted, input) = store.insert_fresh_start_tx(
                transaction,
                &context,
                &snapshot,
                timestamp,
                admission_epoch,
            )?;
            if context.iter().any(|message|matches!(message,MessageBlock::User(user) if user.kind==rustx_types::message::types::InboundKind::Context(rustx_types::message::types::ContextKind::HookContinuation))) {
                let boundary=super::recovery_frontier::read(transaction)?.stop_boundary.ok_or_else(||storage("hook continuation has no durable owner"))?;
                if !matches!(boundary.state,crate::hooks::StopBoundaryState::ContinuationQueued{..}) || persisted.started.attempt_id.as_ref()!=Some(&boundary.attempt_id) {return Err(storage("hook continuation belongs to another Attempt"));}
                store.hook_journal().retire_stop(transaction,&boundary.attempt_id,rustx_types::hooks::HookDisposition::Applied,false)?;
            }
            process_death::reach("before:commit_model_turn_start");
            persisted.verified_snapshot = Some(Box::new(snapshot));
            Ok(Some((ModelStartCommit { request: persisted, admission }, validation, Some(input))))
        })?;
        let Some((result, validation, fresh_input)) = result else {
            return Ok(None);
        };
        let fresh = fresh_input.is_some();
        if let Some(input) = fresh_input {
            input.publish(&self.conn);
        }
        if let Some(validation) = validation {
            validation.after_commit();
        }
        if let Some(admission) = &result.admission {
            process_death::reach("after:adopt_pending_batch");
            for event in &admission.events {
                process_death::reach_event("after:event", &event.event);
            }
        }
        if fresh {
            process_death::reach("after:commit_model_turn_start");
        }
        Ok(Some(result))
    }

    fn settle_model_admission(
        &self,
        attempt: RuntimeEventEnvelope,
        turn: Option<RuntimeEventEnvelope>,
        terminal: RuntimeEventEnvelope,
    ) -> Result<
        (
            Vec<RuntimeEventEnvelope>,
            crate::reading::ConversationReadCut,
        ),
        ConversationStoreError,
    > {
        let owner = self.clone();
        let (events, cut) = self.write_batch(move |transaction| {
            let mut events = if let Some(turn) = turn {
                super::attempt_start::insert(&owner, transaction, attempt, turn)?.to_vec()
            } else {
                vec![
                    persist_event_tx(
                        &owner.conn.event_guard,
                        transaction,
                        &owner.conversation_id,
                        attempt,
                    )?
                    .event,
                ]
            };
            process_death::reach_event("before:event", &terminal.event);
            events.push(
                persist_event_tx(
                    &owner.conn.event_guard,
                    transaction,
                    &owner.conversation_id,
                    terminal,
                )?
                .event,
            );
            let cut = super::reading::cut(transaction, &owner.conversation_id)?;
            Ok((events, cut))
        })?;
        for event in &events {
            process_death::reach_event("after:event", &event.event);
        }
        Ok((events, cut))
    }
    fn latest_contribution_emission(
        &self,
        producer: &rustx_types::runtime::identity::ContextContributorIdentity,
        key: &str,
    ) -> Result<Option<ContributionEmissionRecord>, ConversationStoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        self.contribution_head_lookup_reads
            .fetch_add(1, Ordering::SeqCst);
        let connection = self.lock()?;
        read_contribution_head(&connection, producer, key)
    }
    fn current_logical_step_progress(&self) -> Result<u64, ConversationStoreError> {
        let connection = self.lock()?;
        let value: i64 = connection
            .query_row_cached(
                "SELECT (record->>'$.step_seq') FROM conversations WHERE rowid=rustx_conversation_row()",
                [],
                |row| row.get(0),
            )
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("Todo progress lookup: {error}"))
            })?;
        nonnegative(value, "Todo progress sequence")
    }
    fn load_request_permission_state(
        &self,
        request_id: &RequestId,
    ) -> Result<crate::store::request::RequestPermissionState, ConversationStoreError> {
        self.read_transaction(|transaction| {
            let (snapshot, _, _) = snapshot::require_started_request_tx(
                transaction,
                &self.conversation_id,
                request_id,
            )?;
            Ok(crate::store::request::RequestPermissionState {
                projection_activation: snapshot.history_cut.activation,
                permission_mode: snapshot.permission_mode,
                task_message: snapshot.permission_task_message.clone(),
            })
        })
    }
    fn load_request_snapshot(
        &self,
        request_id: &RequestId,
    ) -> Result<RequestSnapshot, ConversationStoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        self.request_snapshot_body_reads
            .fetch_add(1, Ordering::SeqCst);
        self.read_transaction(|transaction| {
            load_request_snapshot(transaction, &self.conversation_id, request_id)
        })
    }
    fn reconstruct_model_request(
        &self,
        request_id: &rustx_types::runtime::identity::RequestId,
    ) -> Result<rustx_types::model::types::ModelRequest, ConversationStoreError> {
        self.read_transaction(|transaction| {
            let snapshot = load_request_snapshot(transaction, &self.conversation_id, request_id)?;
            snapshot
                .reconstruct_with(|reference| {
                    if reference.conversation_id != self.conversation_id {
                        return Err(
                            crate::model::snapshot::RequestReconstructionError::Conversation(
                                "foreign frozen Original scope".to_owned(),
                            ),
                        );
                    }
                    load_message(transaction, &reference.message_id).map_err(|error| {
                        crate::model::snapshot::RequestReconstructionError::Conversation(
                            error.to_string(),
                        )
                    })
                })
                .map_err(|error| ConversationStoreError::InvalidReference(error.to_string()))
        })
    }
    fn read_request_snapshots(
        &self,
        after_sequence: Option<u64>,
        limit: usize,
    ) -> Result<RequestSnapshotPage, ConversationStoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        self.request_snapshot_page_reads
            .fetch_add(1, Ordering::SeqCst);
        let connection = self.lock()?;
        let after = seq_to_i64(after_sequence.unwrap_or(0))?;
        let limit = i64::try_from(limit)
            .map_err(|_| storage("request snapshot page limit is too large"))?;
        let mut statement = connection.prepare(SNAPSHOT_HEADERS_SQL).map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("request snapshot page: {error}"))
        })?;
        let rows = statement
            .query_map(params![after, limit], |row| {
                let request_id: String = row.get(0)?;
                let sequence: i64 = row.get(1)?;
                Ok((request_id, sequence))
            })
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("request snapshot page query: {error}"))
            })?;
        let rows: Vec<(RequestId, u64)> = rows
            .map(|row| {
                let (request_id, sequence) =
                    row.map_err(|error| storage(format!("request snapshot page row: {error}")))?;
                Ok((RequestId::new(request_id), sequence_from_i64(sequence)?))
            })
            .collect::<Result<_, ConversationStoreError>>()?;
        drop(statement);
        drop(connection);

        let next_sequence = rows.last().map(|(_, sequence)| *sequence);
        let snapshots = rows
            .into_iter()
            .map(|(request_id, _)| self.load_request_snapshot(&request_id))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(RequestSnapshotPage {
            snapshots,
            next_sequence,
        })
    }
}

pub fn request_start_observation_tx(
    transaction: &Transaction<'_>,
    conversation: &ConversationId,
    context: &[MessageBlock],
    snapshot: &RequestSnapshot,
    started: RuntimeEventEnvelope,
    contribution_emissions: Vec<RuntimeEventEnvelope>,
) -> Result<ModelTurnStartCommit, ConversationStoreError> {
    let context_journal_range = Some((
        started.sequence,
        contribution_emissions
            .last()
            .map_or(started.sequence, |event| event.sequence),
    ));
    let context_receipts = canonical_observation_batch(
        transaction,
        conversation,
        &context
            .iter()
            .map(|message| (message.id(), None))
            .collect::<Vec<_>>(),
        context_journal_range,
    )?;
    let mut started = started;
    let status_sources = observation_receipt::status_sources(transaction, conversation, snapshot);
    let shared = observation_receipt::request_start(
        transaction,
        conversation,
        &started,
        &contribution_emissions,
        context_receipts
            .first()
            .map(|receipt| Arc::clone(&receipt.observation)),
        snapshot,
        &status_sources,
    )
    .map(EphemeralObservation::new);
    started.observation.clone_from(&shared);
    let mut contribution_emissions = contribution_emissions;
    for emission in &mut contribution_emissions {
        emission.observation.clone_from(&shared);
    }
    Ok(ModelTurnStartCommit {
        verified_snapshot: None,
        status_sources,
        context_receipts,
        started,
        contribution_emissions,
        disposition: ModelTurnStartCommitDisposition::NewlyCommitted,
    })
}

pub fn validate_fresh_input_binding(
    connection: &Connection,
    snapshot: &RequestSnapshot,
    content: &str,
    configuration: &configuration::FreshConfiguration,
) -> Result<(), ConversationStoreError> {
    configuration.authenticate(connection)?;
    if !document::matches(connection, &snapshot.request_id, content)? {
        return Err(ConversationStoreError::InvalidReference(
            "fresh request stored Snapshot differs from exact admitted values".into(),
        ));
    }
    Ok(())
}

/// Verifies a retried model-turn start against the already-committed durable
/// facts (Issue #12, M9b): the frozen snapshot, the exact ordered
/// request-scoped context committed atomically with it, the request-start
/// event, and the sequence binding must all match exactly.
pub fn verify_committed_start_tx(
    transaction: &rusqlite::Transaction<'_>,
    conversation_id: &ConversationId,
    context: &[MessageBlock],
    snapshot: &RequestSnapshot,
) -> Result<ModelTurnStartCommit, ConversationStoreError> {
    let stored = load_request_snapshot(transaction, conversation_id, &snapshot.request_id)?;
    if stored != *snapshot {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request {} was started with different frozen inputs",
            snapshot.request_id
        )));
    }
    // The durable request-start authority binds the exact ordered
    // request-scoped context of that request: the retried start must carry
    // the complete ordered context the original start committed atomically
    // with it. The frozen `MessageId`s prove exact equality — an empty
    // retry, a prefix, a reorder, or an extra message all fail here — and
    // the per-message body check below rejects same-ids/different-body.
    let supplied_ids: Vec<MessageId> = context
        .iter()
        .map(rustx_conversation::message_id_of)
        .collect();
    if supplied_ids != stored.request_context_ids {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request {} was retried with a different request-scoped context",
            snapshot.request_id
        )));
    }
    for message in context {
        let id = rustx_conversation::message_id_of(message);
        let stored_message = load_message_tx(transaction, &id)?;
        if stored_message != *message {
            return Err(ConversationStoreError::InvalidReference(format!(
                "request {} context message {id} differs from the committed fact",
                snapshot.request_id
            )));
        }
    }
    let (_, started) =
        snapshot::verified_started_request_tx(transaction, conversation_id, &snapshot.request_id)?;
    validate_request_start_metadata(&stored, &started)?;
    validate_primary_request_owner_event(transaction, &started)?;
    let contribution_emissions =
        verify_contribution_start_tx(transaction, context, &stored, &started)?;
    Ok(ModelTurnStartCommit {
        verified_snapshot: None,
        status_sources: Vec::new(),
        context_receipts: Vec::new(),
        started,
        contribution_emissions,
        disposition: ModelTurnStartCommitDisposition::IdempotentReplay,
    })
}

pub fn reconstruct_request_start_reference(
    transaction: &Transaction<'_>,
    envelope: &RuntimeEventEnvelope,
    expected_json: Option<&str>,
) -> Result<ModelRequest, ConversationStoreError> {
    let RuntimeEvent::ModelRequestStarted { request_id, .. } = &envelope.event else {
        return Err(ConversationStoreError::InvalidReference(
            "request reference validation requires a ModelRequestStarted fact".into(),
        ));
    };
    let record: Option<(String, String, String)> = transaction
        .query_row_cached(
            "SELECT content->'$.snapshot',
                    CASE WHEN json_type(content,'$.manifest_digest')='text'
                           AND octet_length(content->>'$.manifest_digest')=64
                         THEN content->>'$.manifest_digest' ELSE '' END,
                    CASE WHEN octet_length(content->>'$.input_digest')=64 THEN content->>'$.input_digest' ELSE '' END
             FROM addressed_revisions WHERE scope=(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind='request' AND key=?2",
            params![envelope.conversation_id.as_str(), request_id.as_str()],
            |row| Ok((row.get(0)?, snapshot::read_manifest_digest(row, 1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("request event reference: {error}"))
        })?;
    let Some((json, digest, input_digest)) = record else {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request-start event references missing Request Snapshot {request_id}"
        )));
    };
    if expected_json.is_some_and(|expected| expected != json) {
        return Err(ConversationStoreError::InvalidReference(
            "fresh request stored Snapshot differs from its exact admitted bytes".into(),
        ));
    }
    if input_digest.is_empty() || stored_snapshot_digest(&json, &input_digest) != digest {
        return Err(ConversationStoreError::InvalidReference(
            "frozen request manifest integrity mismatch".into(),
        ));
    }
    let (mut snapshot, bytes) = configuration::full(transaction, &json, configuration::MAX_BYTES)?;
    validate_snapshot_identity(&snapshot)?;
    validate_request_start_metadata(&snapshot, envelope)?;
    snapshot.input = document::load_input(
        transaction,
        request_id,
        &input_digest,
        configuration::MAX_BYTES - bytes + 2,
    )?;
    reconstruct_snapshot_input(transaction, &envelope.conversation_id, &snapshot)
}

pub fn validate_request_start_metadata(
    snapshot: &RequestSnapshot,
    envelope: &RuntimeEventEnvelope,
) -> Result<(), ConversationStoreError> {
    let RuntimeEvent::ModelRequestStarted {
        request_id,
        model,
        owner,
    } = &envelope.event
    else {
        return Err(ConversationStoreError::InvalidReference(
            "request snapshot is paired with a non-request-start event".to_owned(),
        ));
    };
    if request_id != &snapshot.request_id
        || model != &snapshot.invocation.model
        || !matches!(owner, ModelRequestOwner::Agent { identity } if identity == &snapshot.identity)
        || envelope.attempt_id.as_ref() != Some(&snapshot.identity.attempt_id)
        || envelope.turn_id.as_ref() != Some(&snapshot.identity.turn)
    {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request-start fact does not exactly identify Request Snapshot {}",
            snapshot.request_id
        )));
    }
    Ok(())
}

/// Validates that the exact ordered request-scoped context supplied for a
/// model-turn start equals the frozen `request_context_ids` of its snapshot
/// (Issue #12, M9b).
///
/// This is the one input validation rule shared by the fresh commit and the
/// idempotent retry: the complete ordered `MessageId` set must match before
/// the store chooses a path or touches durable state, so a fresh commit can
/// never persist a snapshot that disagrees with the request-scoped context it
/// appends atomically. The frozen ids prove exact ordered equality — an empty
/// set, a prefix, a reorder, or an extra message all fail here — and the
/// retry path additionally proves per-message body equality against the
/// already-committed fact.
pub fn validate_request_context(
    snapshot: &RequestSnapshot,
    context: &[MessageBlock],
) -> Result<(), ConversationStoreError> {
    let supplied_ids: Vec<MessageId> = context
        .iter()
        .map(rustx_conversation::message_id_of)
        .collect();
    if supplied_ids != snapshot.request_context_ids {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request {} supplied a request-scoped context different from its frozen snapshot",
            snapshot.request_id
        )));
    }
    Ok(())
}

impl SqliteConversationStore {
    /// Retries reuse the committed Todo progress and directory, including any
    /// replacement directory installed by overflow compaction.
    fn advance_logical_step_tx(
        transaction: &Transaction<'_>,
        snapshot: &RequestSnapshot,
    ) -> Result<(), ConversationStoreError> {
        if snapshot.identity.retry_number != 0 {
            return Ok(());
        }
        let next = read_logical_step_progress_tx(transaction)?
            .checked_add(1)
            .ok_or(ConversationStoreError::SequenceExhausted)?;
        let directory = super::encode(&snapshot.code_mode, "Code Mode directory")?;
        transaction
            .execute_cached(
                "UPDATE conversations SET record=json_set(record,'$.step_seq',?1,'$.code_mode',json(?2))
                 WHERE rowid=rustx_conversation_row()",
                params![seq_to_i64(next)?, directory],
            )
            .map_err(|error| {
                crate::sqlite::sqlite_error(
                    &error,
                    format!("update logical step state: {error}"),
                )
            })?;
        Ok(())
    }
    /// Inserts the fresh model-turn start facts into `transaction`: the
    /// request-scoped canonical context, the frozen snapshot, the
    /// `ModelRequestStarted` event, and the sequence binding (Issue #12,
    /// M9b).
    #[allow(clippy::too_many_lines, clippy::too_many_arguments)] // Atomic start transition with independently authenticated immutable bindings.
    fn insert_fresh_start_tx(
        &self,
        transaction: &rusqlite::Transaction<'_>,
        context: &[MessageBlock],
        snapshot: &RequestSnapshot,
        timestamp: DateTime<Utc>,
        admission_epoch: u64,
    ) -> Result<(crate::ModelTurnStartCommit, document::CommittedInput), ConversationStoreError>
    {
        #[cfg(any(test, feature = "test-hooks"))]
        if self.consume_request_start_fault(RequestStartFaultOperation::BeforeContextAppend) {
            return Err(storage(
                "fault injected: before request-start context append",
            ));
        }
        if !context.is_empty() {
            ensure_surface_head(transaction)?;
        }
        for message in context {
            if transcript_visible_message(message) {
                return Err(ConversationStoreError::InvalidReference(
                    "request-scoped context must use a hidden Context-kind User message".to_owned(),
                ));
            }
            append_message_and_surface(transaction, message)?;
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if self.consume_request_start_fault(RequestStartFaultOperation::AfterContextAppend) {
            return Err(storage(
                "fault injected: after request-start context append",
            ));
        }
        validate_canonical_frontier(transaction, snapshot.canonical_frontier)?;
        validate_accepted_continuation_source(transaction, &self.conversation_id, snapshot)?;
        let warm = projection::validate_warm_selection(
            transaction,
            &self.conversation_id,
            snapshot,
            &self.conn.history_cache,
            admission_epoch,
        )?;
        if !warm {
            projection::validate_request_selection(transaction, &self.conversation_id, snapshot)?;
        } // Retry belongs to the Attempt's original adoption, independent of the
        // selected model context, media transformations or later steering.
        // next_event_sequence is the inclusive committed J frontier in this
        // same transaction, before the new RequestStarted row is appended.
        let tail = super::journal::read_tail(transaction, &self.conversation_id)?;
        let through = sequence_from_i64(tail.through)?;
        let retry_message_id =
            reading::attempt_prompt(transaction, &snapshot.identity.attempt_id, through)?;
        let input_json = document::encode_input(snapshot)?;
        let configuration = configuration::persist(transaction, snapshot, input_json.len())?;
        let json = &configuration.json;
        // The document and the matching start position commit together.
        let start_sequence = sequence_from_i64(
            tail.through
                .checked_add(1)
                .ok_or_else(|| storage("event sequence exhausted"))?,
        )?;
        let (document, input_evidence) = document::freeze(
            transaction,
            self,
            tail.next_position,
            start_sequence,
            snapshot,
            &configuration,
            &input_json,
            retry_message_id.as_ref(),
        )?;
        let configuration = &configuration.documents;
        #[cfg(any(test, feature = "test-hooks"))]
        if self.consume_request_start_fault(RequestStartFaultOperation::AfterSnapshotInsert) {
            return Err(storage(
                "fault injected: after request-start snapshot insert",
            ));
        }
        let event = RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: EventId::new(""),
            sequence: 0,
            conversation_id: self.conversation_id.clone(),
            attempt_id: Some(snapshot.identity.attempt_id.clone()),
            turn_id: Some(snapshot.identity.turn.clone()),
            timestamp,
            event: RuntimeEvent::ModelRequestStarted {
                request_id: snapshot.request_id.clone(),
                model: snapshot.invocation.model.clone(),
                owner: ModelRequestOwner::Agent {
                    identity: snapshot.identity.clone(),
                },
            },
        };
        #[cfg(any(test, feature = "test-hooks"))]
        if Self::consume(&self.fail_event_remaining) {
            return Err(storage(
                "fault injected: request-start event journal commit",
            ));
        } // Validate the original stored R and its immutable C dependencies once,
        // after insertion (including any native SQLite trigger effects).
        validate_fresh_input_binding(transaction, snapshot, &document, configuration)?;
        let input =
            if warm && self.conn.history_cache.epoch.load(Ordering::Acquire) == admission_epoch {
                None
            } else {
                Some(reconstruct_request_start_reference(
                    transaction,
                    &event,
                    Some(json),
                )?)
            };
        let validated_epoch = self.conn.history_cache.epoch.load(Ordering::Acquire);
        if let Some(input) = &input {
            for association in &snapshot.tool_associations {
                let source = &association.source;
                if source.assistant.conversation_id != self.conversation_id {
                    return Err(ConversationStoreError::InvalidReference(
                        "foreign request Tool source".into(),
                    ));
                }
                let original = load_message(transaction, &source.assistant.message_id)?;
                if !source.assistant.matches(&original) {
                    return Err(ConversationStoreError::InvalidReference(
                        "changed request Tool source".into(),
                    ));
                }
                let MessageBlock::Assistant(assistant) = original else {
                    return Err(ConversationStoreError::InvalidReference(
                        "request Tool source is not Assistant".into(),
                    ));
                };
                let Some(rustx_types::message::types::AssistantContentBlock::ToolCall(physical)) =
                    assistant.content.get(source.block.get() as usize)
                else {
                    return Err(ConversationStoreError::InvalidReference(
                        "request Tool source occurrence is missing".into(),
                    ));
                };
                let rustx_types::model::projected::ModelMessageView::Assistant(projected) =
                    input.messages[association.call.message.item_index as usize].view()
                else {
                    unreachable!("frozen association validated");
                };
                let rustx_types::message::types::AssistantContentBlock::ToolCall(call) =
                    &projected[association.call.block.0 as usize]
                else {
                    unreachable!("frozen association validated");
                };
                if call.tool_id != physical.tool_id {
                    return Err(ConversationStoreError::InvalidReference(
                        "request Tool source names a different physical Tool".into(),
                    ));
                }
            }
        }
        // The intervening document writes can change the Journal only through
        // a trigger. Keep the tail reserved above on the trigger-free path.
        let trigger_free = self.conn.event_guard.can_prepare(transaction)?;
        let persisted = persist_event_tx_internal(
            &self.conn.event_guard,
            transaction,
            &self.conversation_id,
            event,
            false,
            Some(&ValidatedRequestStart {
                transaction,
                snapshot,
                tail: trigger_free.then_some(&tail),
            }),
        )?;
        if persisted.event.sequence != start_sequence
            || (!trigger_free
                && document::wire_sequence(transaction, &snapshot.request_id)?
                    != Some(start_sequence))
        {
            return Err(ConversationStoreError::InvalidReference(
                "request start sequence changed during admission".into(),
            ));
        }
        // Todo progress is a conversation-owned semantic coordinate, not a
        // Surface append count. Advance it only for the first request of a
        // logical primary step and do so after this start's request context
        // and ModelRequestStarted fact have staged. The enclosing transaction
        // makes the resulting value the exact origin of any Todo emission
        // committed below; a failed or cancelled start rolls it back.
        Self::advance_logical_step_tx(transaction, snapshot)?;
        #[cfg(any(test, feature = "test-hooks"))]
        if self.consume_request_start_fault(RequestStartFaultOperation::AfterCompletionInsert) {
            return Err(storage("fault injected: after request-start event insert"));
        }
        // Contribution emissions are semantic observations of the logical
        // step, not one emission per transport attempt. A transient or
        // overflow retry may carry the same status metadata in its snapshot
        // when the canonical status message remains on the frozen Surface,
        // but only the initial request owns the durable emission facts.
        let contribution_emissions = if snapshot.identity.retry_number == 0 {
            self.insert_contribution_emissions_tx(transaction, snapshot, timestamp)?
        } else {
            Vec::new()
        };
        let result = request_start_observation_tx(
            transaction,
            &self.conversation_id,
            context,
            snapshot,
            persisted.event,
            contribution_emissions,
        )?;
        // The binding was validated after its insertion above. Only a custom SQL
        // program run by a later write in this transaction could change it.
        if !(trigger_free && self.conn.event_guard.can_prepare(transaction)?) {
            validate_fresh_input_binding(transaction, snapshot, &document, configuration)?;
        }
        if self.conn.history_cache.epoch.load(Ordering::Acquire) != validated_epoch {
            reconstruct_request_start_reference(transaction, &result.started, Some(json))?;
        }
        Ok((result, input_evidence))
    }
    pub fn insert_contribution_emissions_tx(
        &self,
        transaction: &rusqlite::Transaction<'_>,
        snapshot: &RequestSnapshot,
        timestamp: DateTime<Utc>,
    ) -> Result<Vec<RuntimeEventEnvelope>, ConversationStoreError> {
        if snapshot
            .contributions
            .iter()
            .all(|contribution| contribution.emissions.is_empty())
        {
            return Ok(Vec::new());
        }
        let logical_step_origin = read_logical_step_progress_tx(transaction)?;
        let mut persisted_emissions = Vec::new();
        for contribution in &snapshot.contributions {
            for emission in &contribution.emissions {
                let emission_event = RuntimeEventEnvelope {
                    tool_occurrence: None,
                    observation: None,
                    event_id: contribution_emission_event_id(
                        &snapshot.request_id,
                        &contribution.producer,
                        emission,
                    ),
                    sequence: 0,
                    conversation_id: self.conversation_id.clone(),
                    attempt_id: Some(snapshot.identity.attempt_id.clone()),
                    turn_id: Some(snapshot.identity.turn.clone()),
                    timestamp,
                    event: RuntimeEvent::ContextContributionEmitted {
                        producer: contribution.producer.clone(),
                        request_id: snapshot.request_id.clone(),
                        message_id: contribution.message_id.clone(),
                        emission: emission.clone(),
                        logical_step_origin,
                    },
                };
                let persisted = persist_event_tx_deferred(
                    &self.conn.event_guard,
                    transaction,
                    &self.conversation_id,
                    emission_event,
                )?;
                #[cfg(any(test, feature = "test-hooks"))]
                if self.consume_request_start_fault(
                    RequestStartFaultOperation::AfterContributionEventInsert,
                ) {
                    return Err(storage(
                        "fault injected: after contribution emission event insert",
                    ));
                }
                persisted_emissions.push(persisted.event);
            }
        }
        Ok(persisted_emissions)
    }
}

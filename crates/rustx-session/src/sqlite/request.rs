//! The Request Snapshot domain and the atomic model-turn start transition.

use crate::sqlite::statements::FixedStatements;

use crate::sqlite::auxiliary;
use crate::sqlite::journal::{JournalTail, tail_columns};
use rusqlite::OptionalExtension;
use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode;
use rustx_model::snapshot::ModelRequestOwner;
pub mod configuration;
pub mod contribution;
pub(crate) mod document;
pub(super) mod input;
pub mod snapshot;

use self::contribution::{
    read_contribution_head, validate_contribution_start, verify_frozen_contributions_tx,
};
use self::snapshot::{
    load_request_snapshot, reconstruct_snapshot_input, stored_snapshot_digest,
    validate_accepted_continuation_source, validate_snapshot_identity,
};
#[cfg(any(test, feature = "test-hooks"))]
use super::RequestStartFaultOperation;
use super::canonical::canonical_observation_batch;
use super::canonical::ledger::transcript_visible_message;
pub use super::journal::is_terminal;
use super::{
    Session, nonnegative, observation_receipt, projection, reading, seq_to_i64, sequence_from_i64,
    storage,
};
use crate::model::snapshot::RequestSnapshot;
use crate::process_death;
use crate::request::{
    ActivationBudget, ModelAdmissionCommit, ModelStartCommit, StagedModelAdmission,
};
use crate::{ContributionEmissionRecord, ModelTurnStartCommit, RequestSnapshotPage, StoreError};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, Transaction, params};
use rustx_events::types::{EphemeralObservation, RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{AttemptId, ConversationId, MessageId, RequestId};
use rustx_model::types::ModelRequest;
use rustx_transcript::message::types::MessageBlock;

#[cfg(any(test, feature = "test-hooks"))]
use std::sync::atomic::Ordering;

pub const SNAPSHOT_HEADERS_SQL: &str = "SELECT e.event_json->>'$.request_id',r.wire_sequence FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=3 AND r.ref_key='' AND r.kind_code=3 AND r.wire_sequence>?1 ORDER BY r.wire_sequence LIMIT ?2";

fn activation_budget(connection: &Connection) -> Result<Option<ActivationBudget>, StoreError> {
    connection.query_row_cached(
        "SELECT record->>'$.activation',record->>'$.expires',
                (record->>'$.step_seq')-(record->>'$.step_base')
         FROM conversations WHERE rowid=rustx_conversation_row() AND owner_conversation_id IS NOT NULL AND record->>'$.owner_agent' IS NOT NULL",
        [],
        |row| Ok((row.get::<_,String>(0)?,row.get::<_,i64>(1)?,row.get::<_,u64>(2)?)),
    ).optional().map_err(|error| super::sqlite_error(&error, format!("activation budget: {error}")))?
        .map(|(activation, expiry, calls)| Ok(ActivationBudget {
            activation: rustx_identity::SubagentId::new(activation),
            expires_at: DateTime::from_timestamp_millis(expiry).ok_or_else(|| storage("invalid activation expiry"))?,
            calls,
        })).transpose()
}

struct StartPosition {
    step: u64,
    predecessor: Option<String>,
}

fn admit_start(
    transaction: &Transaction<'_>,
    conversation: &ConversationId,
    snapshot: &RequestSnapshot,
) -> Result<(JournalTail, StartPosition), StoreError> {
    // A terminal fact without its start also occupies the request identity.
    // The document primary key rejects an unjournaled snapshot on insertion.
    let (tail, journal, step, owner, predecessor) = transaction
        .query_row_cached(
            concat!(
                "SELECT ",
                tail_columns!(),
                ",EXISTS(SELECT 1 FROM event_refs
                         WHERE conversation_id=c.id AND scope_kind=1 AND ref_key=?2),
                  c.record->>'$.step_seq',c.owner_conversation_id,c.primary_request
                 FROM conversations c WHERE c.id=rustx_conversation_row() AND c.key=?1"
            ),
            params![conversation.as_str(), snapshot.request_id.as_str()],
            |row| {
                Ok((
                    JournalTail::from_row(row)?,
                    row.get::<_, bool>(24)?,
                    row.get::<_, u64>(25)?,
                    row.get::<_, Option<i64>>(26)?,
                    row.get(27)?,
                ))
            },
        )
        .map_err(|error| super::sqlite_error(&error, format!("request admission: {error}")))?;
    if journal {
        return Err(StoreError::InvalidReference(format!(
            "request {} already has Journal evidence",
            snapshot.request_id
        )));
    }
    let fresh = snapshot.identity.retry_number == 0;
    if owner.is_some()
        && let Some(budget) = activation_budget(transaction)?
    {
        if Utc::now() >= budget.expires_at {
            return Err(StoreError::ActivationExpired);
        }
        if fresh && budget.exhausted() {
            return Err(StoreError::ActivationExhausted);
        }
    }
    let next = step + u64::from(fresh);
    seq_to_i64(next)?;
    Ok((
        tail,
        StartPosition {
            step: next,
            predecessor,
        },
    ))
}

impl Session {
    /// A root conversation has no activation budget.
    pub fn activation_budget(&self) -> Result<Option<ActivationBudget>, StoreError> {
        activation_budget(&*self.lock()?)
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn workflow_correction_turn(&self) -> Result<Option<u32>, StoreError> {
        self.lock()?.query_row_cached(
            "SELECT record->>'$.workflow_correction' FROM conversations WHERE rowid=rustx_conversation_row()",
            [], |row| row.get(0),
        ).map_err(|error| super::sqlite_error(&error, "workflow correction"))
    }

    /// Last committed Direct presentation in the active context, including an empty catalog.
    pub fn direct_declarations(&self) -> Result<Option<crate::DirectDeclarations>, StoreError> {
        Ok(self.tool_presentation()?.map(|p| p.declarations))
    }

    pub fn tool_presentation(
        &self,
    ) -> Result<Option<crate::request::ToolPresentation>, StoreError> {
        configuration::tool_presentation(&*self.lock()?)
    }

    /// Current context only. A fork owns its own request starts and directory.
    pub fn code_mode_state(&self) -> Result<Option<crate::CodeModeState>, StoreError> {
        configuration::code_mode_state(&*self.lock()?)
    }

    /// Reads the ownership recorded by the exact request-start Journal fact.
    /// Missing or inconsistent ownership for an existing request is an error.
    pub fn load_request_owner(
        &self,
        request_id: &RequestId,
    ) -> Result<Option<ModelRequestOwner>, StoreError> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("request owner read transaction: {error}"))
        })?;
        auxiliary::load_request_owner_tx(&transaction, &self.conversation_id, request_id)
    }

    /// Bounded native Attempt outline, including immutable copied origins.
    /// Native opening-input ownership for one actual Attempt at a Journal cut.
    pub fn attempt_prompt(
        &self,
        attempt: &AttemptId,
        through: u64,
    ) -> Result<Option<MessageId>, StoreError> {
        reading::attempt_prompt(&*self.lock()?, attempt, through)
    }
    /// Returns `None` if the staged admission must be prepared again.
    #[allow(clippy::too_many_lines)]
    pub fn commit_model_start_with_admission(
        &self,
        prepared: crate::working_set::PreparedCanonicalBatch,
        snapshot: RequestSnapshot,
        timestamp: DateTime<Utc>,
        admission: Option<StagedModelAdmission>,
    ) -> Result<Option<ModelStartCommit>, StoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        let _stage = crate::sqlite::query_work::time_stage("commit_start");
        validate_snapshot_identity(&snapshot)?;
        if snapshot
            .input
            .root
            .as_ref()
            .is_some_and(|root| root.frozen_count != root.count)
        {
            return Err(StoreError::InvalidReference(
                "selected input lacks bounded frozen evidence".into(),
            ));
        }
        validate_request_context(&snapshot, prepared.messages())?;
        validate_contribution_start(&snapshot, prepared.messages())?;
        let store = self.clone();
        let result = self.write_batch_if(move |transaction| {
            let context = prepared.messages();
            let selection_version = store.conn.selection_version(transaction)?;
            let (tail, position) = admit_start(transaction, &store.conversation_id, &snapshot)?;
            let (admission,tail) = if let Some(StagedModelAdmission {batch, start}) = admission {
                let watermark = batch.watermark;
                let mut current = super::inbox::load_pending_until(transaction, watermark)?;
                let shortened = crate::inbox::select_lane(&mut current, start.is_none());
                let cut = super::compaction_resources::cut(transaction, &store.conversation_id)?;
                if batch.conversation_id != store.conversation_id
                    || cut.ledger.0.checked_add(batch.items.len() as u64)
                        != Some(snapshot.history_cut.ledger.0)
                    || cut.projection_activation != snapshot.history_cut.activation
                    || current.len() != batch.items.len()
                    || !current.iter().zip(&batch.items).all(|(row, selected)| {
                        row.sequence == selected.sequence
                            && row.revision == selected.revision
                            && row.message == selected.message
                    })
                {
                    return Ok(None);
                }
                let active = start.is_none().then(|| snapshot.identity.attempt_id.clone());
                let (adopted,mut tail) =
                    store.stage_selected(transaction, tail, watermark, active, current, shortened)?;
                let events = if let Some([attempt, turn]) = start {
                    super::attempt_start::insert(&store, transaction, &mut tail, attempt, turn,Some(&adopted))?.to_vec()
                } else {
                    Vec::new()
                };
                process_death::reach("before:adopt_pending_batch");
                (Some(ModelAdmissionCommit {adopted,events}),tail)
            } else {
                (None,tail)
            };
            // The tail includes staged steering. Its ledger is published with
            // the request, and excludes the request-scoped context appended below.
            if snapshot.history_cut.base_frontier > snapshot.history_cut.ledger
                || snapshot.history_cut.ledger.0 > tail.surface_revision
            {
                return Err(StoreError::InvalidReference(
                    "invalid Request History Cut".into(),
                ));
            }
            if snapshot.identity.retry_number != 0 {
                verify_frozen_contributions_tx(transaction, &snapshot, context)?;
            }
            let (persisted, input) = store.insert_start_tx(
                tail,
                transaction,
                context,
                &snapshot,
                timestamp,
                selection_version,
                &position,
            )?;
            if context.iter().any(|message|matches!(message,MessageBlock::User(user) if user.kind==rustx_transcript::message::types::InboundKind::Context(rustx_transcript::message::types::ContextKind::HookContinuation))) {
                let boundary=super::work::stop_boundary(transaction)?.ok_or_else(||storage("hook continuation has no durable owner"))?;
                if !matches!(boundary.state,rustx_transcript::hooks::StopBoundaryState::ContinuationQueued{..}) || persisted.started.attempt_id.as_ref()!=Some(&boundary.attempt_id) {return Err(storage("hook continuation belongs to another Attempt"));}
                store.hook_journal().retire_stop(transaction,&boundary.attempt_id,rustx_transcript::hooks::HookDisposition::Applied,false)?;
            }
            process_death::reach("before:commit_model_turn_start");
            Ok(Some((ModelStartCommit { request: persisted, admission, context:prepared, snapshot }, input)))
        })?;
        let Some((result, input)) = result else {
            return Ok(None);
        };
        self.begin_output(&result.snapshot);
        input.publish(&self.conn);
        if let Some(admission) = &result.admission {
            process_death::reach("after:adopt_pending_batch");
            for event in &admission.events {
                process_death::reach_event("after:event", &event.event);
            }
        }
        process_death::reach("after:commit_model_turn_start");
        Ok(Some(result))
    }

    /// Keep rejected input editable. A later arrival wakes the queue even if
    /// it committed while the failed attempt was preparing its first request.
    pub fn settle_model_admission(
        &self,
        attempt: RuntimeEventEnvelope,
        turn: Option<RuntimeEventEnvelope>,
        terminal: RuntimeEventEnvelope,
        received: u64,
    ) -> Result<Vec<RuntimeEventEnvelope>, StoreError> {
        use super::journal::Append;
        let owner = self.clone();
        let events = self.write_batch(move |transaction| {
            let mut tail = super::journal::read_tail(transaction, &owner.conversation_id)?;
            let mut events = if let Some(turn) = turn {
                super::attempt_start::insert(&owner, transaction, &mut tail, attempt, turn, None)?
                    .to_vec()
            } else {
                vec![
                    tail.batched(&owner, transaction, attempt, Append::Single)?
                        .event,
                ]
            };
            process_death::reach_event("before:event", &terminal.event);
            events.push(
                tail.batched(
                    &owner,
                    transaction,
                    terminal,
                    Append::RejectedInput(received),
                )?
                .event,
            );
            Ok(events)
        })?;
        for event in &events {
            process_death::reach_event("after:event", &event.event);
        }
        Ok(events)
    }
    /// Reads the most recent journal emission for the producer and semantic key.
    pub fn latest_contribution_emission(
        &self,
        producer: &rustx_identity::ContextContributorIdentity,
        key: &str,
    ) -> Result<Option<ContributionEmissionRecord>, StoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        self.contribution_head_lookup_reads
            .fetch_add(1, Ordering::SeqCst);
        let connection = self.lock()?;
        read_contribution_head(&connection, producer, key)
    }
    /// Reads the bounded Todo progress sequence used by the concrete Todo
    /// reminder policy. It advances only in the fresh logical model-turn
    /// start transaction, never for request-scoped context or Agent Status
    /// appends.
    pub fn current_logical_step_progress(&self) -> Result<u64, StoreError> {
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
}
impl crate::SessionReader {
    /// Reads the committed request's authenticated permission metadata only.
    /// Selected input and historical tool associations remain deferred to full reads.
    pub fn load_request_permission_state(
        &self,
        request_id: &RequestId,
    ) -> Result<crate::request::RequestPermissionState, StoreError> {
        self.read_transaction(|transaction| self.request_permission_tx(transaction, request_id))
    }

    fn request_permission_tx(
        &self,
        transaction: &Transaction<'_>,
        request_id: &RequestId,
    ) -> Result<crate::request::RequestPermissionState, StoreError> {
        let (snapshot, _, _) =
            snapshot::require_started_request_tx(transaction, &self.conversation_id, request_id)?;
        Ok(crate::request::RequestPermissionState::from(&*snapshot))
    }

    /// Only a reminder on the current projection suppresses the next reminder.
    /// The primary task survives compaction, but never crosses a fork.
    pub fn permission_reminder(
        &self,
        latest_primary: Option<&RequestId>,
    ) -> Result<(Option<ExecutionPermissionMode>, Option<MessageId>), StoreError> {
        let lineage = self.lineage_request();
        if latest_primary.is_none() && lineage.is_none() {
            return Ok((None, None));
        }
        self.read_transaction(|tx| {
            let current = self.projection_activation_tx(tx, None)?;
            if let Some(id) = latest_primary {
                let state = self.request_permission_tx(tx, id)?;
                return Ok((
                    (state.projection_activation == current).then_some(state.permission_mode),
                    state.task_message,
                ));
            }
            // No activation at the head implies no inherited checkpoint either.
            let same = current.0 == 0 || self.projection_activation_tx(tx, Some(0))? == current;
            let mode = lineage
                .filter(|_| same)
                .and_then(|lineage| lineage.permission_mode);
            Ok((mode, None))
        })
    }

    /// Loads one immutable Request Snapshot on demand.
    pub fn load_request_snapshot(
        &self,
        request_id: &RequestId,
    ) -> Result<RequestSnapshot, StoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        self.request_snapshot_body_reads
            .fetch_add(1, Ordering::SeqCst);
        self.read_transaction(|transaction| {
            load_request_snapshot(transaction, &self.conversation_id, request_id)
        })
    }
    /// Reconstructs a historical provider-neutral request entirely from
    /// durable Request Snapshot, Surface, and Ledger facts.
    pub fn resume_model_input(
        &self,
        snapshot: &RequestSnapshot,
    ) -> Result<rustx_model::types::ModelRequest, StoreError> {
        self.read_transaction(|transaction| {
            reconstruct_snapshot_input(transaction, &self.conversation_id, snapshot)
        })
    }
    pub fn reconstruct_model_request(
        &self,
        request_id: &rustx_identity::RequestId,
    ) -> Result<rustx_model::types::ModelRequest, StoreError> {
        self.read_transaction(|transaction| {
            let snapshot = load_request_snapshot(transaction, &self.conversation_id, request_id)?;
            reconstruct_snapshot_input(transaction, &self.conversation_id, &snapshot)
        })
    }
    /// Reads a bounded page of immutable Request Snapshots in durable request
    /// start order. `after_sequence` is an exclusive Event Journal sequence
    /// cursor; the returned cursor is the last snapshot's start sequence.
    pub fn read_request_snapshots(
        &self,
        after_sequence: Option<u64>,
        limit: usize,
    ) -> Result<RequestSnapshotPage, StoreError> {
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
            .collect::<Result<_, StoreError>>()?;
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

fn request_start_observation_tx(
    transaction: &crate::sqlite::WriteTx<'_, '_>,
    store: &Session,
    tail: &JournalTail,
    context: Vec<super::canonical::ledger::WrittenMessage>,
    snapshot: &RequestSnapshot,
    persisted: super::journal::PersistedEvent,
    contribution_emissions: Vec<RuntimeEventEnvelope>,
) -> Result<ModelTurnStartCommit, StoreError> {
    let conversation = &store.conversation_id;
    let mut started = persisted.event;
    let context_receipts = canonical_observation_batch(transaction, store, tail, context)?;
    let mut contribution_emissions = contribution_emissions;
    let status_sources = if transaction.observed {
        let status_sources =
            observation_receipt::status_sources(transaction, conversation, snapshot);
        let shared = observation_receipt::request_start(
            transaction,
            || tail.cut(transaction, conversation).ok(),
            persisted.witness,
            &contribution_emissions,
            context_receipts
                .first()
                .and_then(|receipt| receipt.observation.clone()),
            snapshot,
            &status_sources,
        )
        .map(EphemeralObservation::new);
        started.observation.clone_from(&shared);
        for emission in &mut contribution_emissions {
            emission.observation.clone_from(&shared);
        }
        status_sources
    } else {
        Vec::new()
    };
    Ok(ModelTurnStartCommit {
        status_sources,
        context_receipts,
        started,
        contribution_emissions,
    })
}

pub fn reconstruct_request_start_reference(
    transaction: &Transaction<'_>,
    envelope: &RuntimeEventEnvelope,
) -> Result<ModelRequest, StoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    let _stage = crate::sqlite::query_work::time_stage("reconstruct_start");
    let RuntimeEvent::ModelRequestStarted { request_id, .. } = &envelope.event else {
        return Err(StoreError::InvalidReference(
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
             FROM documents WHERE scope=(CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind='request' AND key=?2",
            params![envelope.conversation_id.as_str(), request_id.as_str()],
            |row| Ok((row.get(0)?, snapshot::read_manifest_digest(row, 1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("request event reference: {error}"))
        })?;
    let Some((json, digest, input_digest)) = record else {
        return Err(StoreError::InvalidReference(format!(
            "request-start event references missing Request Snapshot {request_id}"
        )));
    };
    if input_digest.is_empty() || stored_snapshot_digest(&json, &input_digest) != digest {
        return Err(StoreError::InvalidReference(
            "frozen request manifest integrity mismatch".into(),
        ));
    }
    let (mut snapshot, bytes) = configuration::full(transaction, &json, configuration::MAX_BYTES)?;
    validate_snapshot_identity(&snapshot)?;
    validate_request_start_metadata(&snapshot, envelope)?;
    let stored = input::read(
        transaction,
        &snapshot,
        &input_digest,
        configuration::MAX_BYTES - bytes + 2,
    )?;
    (snapshot.input, _) = stored.select(
        transaction,
        &envelope.conversation_id,
        &snapshot,
        input::Selection::Complete,
    )?;
    reconstruct_snapshot_input(transaction, &envelope.conversation_id, &snapshot)
}

pub fn validate_request_start_metadata(
    snapshot: &RequestSnapshot,
    envelope: &RuntimeEventEnvelope,
) -> Result<(), StoreError> {
    let RuntimeEvent::ModelRequestStarted {
        request_id,
        model,
        owner,
    } = &envelope.event
    else {
        return Err(StoreError::InvalidReference(
            "request snapshot is paired with a non-request-start event".to_owned(),
        ));
    };
    if request_id != &snapshot.request_id
        || model != &snapshot.invocation.model
        || !matches!(owner, ModelRequestOwner::Agent { identity } if identity == &snapshot.identity)
        || envelope.attempt_id.as_ref() != Some(&snapshot.identity.attempt_id)
        || envelope.turn_id.as_ref() != Some(&snapshot.identity.turn)
    {
        return Err(StoreError::InvalidReference(format!(
            "request-start fact does not exactly identify Request Snapshot {}",
            snapshot.request_id
        )));
    }
    Ok(())
}

/// Validates that the exact ordered request-scoped context supplied for a
/// model-turn start equals the frozen `request_context_ids` of its snapshot
pub fn validate_request_context(
    snapshot: &RequestSnapshot,
    context: &[MessageBlock],
) -> Result<(), StoreError> {
    let supplied_ids: Vec<MessageId> = context
        .iter()
        .map(crate::working_set::message_id_of)
        .collect();
    if supplied_ids != snapshot.request_context_ids {
        return Err(StoreError::InvalidReference(format!(
            "request {} supplied a request-scoped context different from its frozen snapshot",
            snapshot.request_id
        )));
    }
    Ok(())
}

impl Session {
    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    fn insert_start_tx(
        &self,
        mut tail: super::journal::JournalTail,
        transaction: &crate::sqlite::WriteTx<'_, '_>,
        context: &[MessageBlock],
        snapshot: &RequestSnapshot,
        timestamp: DateTime<Utc>,
        selection_version: Option<projection::SelectionVersion>,
        position: &StartPosition,
    ) -> Result<(crate::ModelTurnStartCommit, document::CommittedInput), StoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        if self.consume_request_start_fault(RequestStartFaultOperation::BeforeContextAppend) {
            return Err(storage(
                "fault injected: before request-start context append",
            ));
        }
        let mut written = Vec::with_capacity(context.len());
        let emissions: Vec<_> = snapshot
            .contributions
            .iter()
            .filter(|entry| snapshot.request_context_ids.contains(&entry.message_id))
            .flat_map(|entry| {
                entry
                    .emissions
                    .iter()
                    .map(move |emission| (entry, emission))
            })
            .collect();
        let events = 1 + emissions.len();
        for message in context {
            if transcript_visible_message(message) {
                return Err(StoreError::InvalidReference(
                    "request-scoped context must use a hidden Context-kind User message".to_owned(),
                ));
            }
            written.push(super::canonical::ledger::append(
                &mut tail,
                transaction,
                &self.conversation_id,
                message,
                super::canonical::ledger::Origin::Context { events },
            )?);
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if self.consume_request_start_fault(RequestStartFaultOperation::AfterContextAppend) {
            return Err(storage(
                "fault injected: after request-start context append",
            ));
        }
        if snapshot.canonical_frontier.0 > tail.surface_revision {
            return Err(StoreError::InvalidReference(
                "snapshot canonical frontier is beyond durable history".into(),
            ));
        }
        validate_accepted_continuation_source(transaction, &self.conversation_id, snapshot)?;
        let frozen = projection::validate_warm_selection(
            transaction,
            context,
            &self.conversation_id,
            snapshot,
            &self.conn,
            selection_version,
        )?;
        let frozen = match frozen {
            Some(history) => Some(history),
            None => projection::validate_request_selection(
                transaction,
                &self.conversation_id,
                snapshot,
            )?,
        };
        let input = input::freeze(snapshot, frozen)?;
        let start_sequence = sequence_from_i64(
            tail.through
                .checked_add(1)
                .ok_or_else(|| storage("event sequence exhausted"))?,
        )?;
        let input_evidence = document::freeze(
            transaction,
            self,
            tail.next_position,
            start_sequence,
            snapshot,
            selection_version,
            position.predecessor.as_deref(),
            &input,
        )?;
        #[cfg(any(test, feature = "test-hooks"))]
        if self.consume_request_start_fault(RequestStartFaultOperation::AfterSnapshotInsert) {
            return Err(storage(
                "fault injected: after request-start snapshot insert",
            ));
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if Self::consume(&self.fail_event_remaining) {
            return Err(storage(
                "fault injected: request-start event journal commit",
            ));
        }
        let (persisted, contribution_emissions) = self.persist_request_start(
            transaction,
            snapshot,
            timestamp,
            &mut tail,
            position.step,
            &emissions,
        )?;
        let result = request_start_observation_tx(
            transaction,
            self,
            &tail,
            written,
            snapshot,
            persisted,
            contribution_emissions,
        )?;
        Ok((result, input_evidence))
    }
}

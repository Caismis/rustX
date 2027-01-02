//! The Event Journal domain: validated execution-fact persistence.

use super::{attempt_start, event_insert};
use crate::sqlite::statements::FixedStatements;
#[cfg(test)]
mod identity_review_tests;
#[cfg(test)]
mod identity_tests;
#[cfg(all(test, target_os = "linux"))]
mod identity_write_tests;
#[cfg(test)]
mod tests;
mod workflow_delivery;

use super::sqlite_error;

use crate::sqlite::request::snapshot::find_request_start_event;
use crate::sqlite::schema::validate_primary_request_owner_event;
use rusqlite::OptionalExtension;
use rustx_model::snapshot::ModelRequestOwner;
pub mod reference;

use self::reference::{
    native_approval_key, validate_agent_admission_reference, validate_event_reference,
};
#[cfg(any(test, feature = "test-hooks"))]
use super::RequestStartFaultOperation;
use super::canonical::ledger::load_message_tx;
use super::schema::presentation_statements;
use super::{
    Session, decode, journal_prefix, observation_receipt, observation_state, seq_to_i64,
    sequence_from_i64, storage,
};
use crate::model::snapshot::RequestSnapshot;
use crate::process_death;
use rusqlite::{Connection, Transaction, params};
use rustx_events::interaction::InteractionSubject;
use rustx_events::types::{
    EphemeralObservation, RuntimeEvent, RuntimeEventEnvelope, contribution_emission_event_id,
};
use rustx_identity::{AttemptId, ConversationId, EventId, MessageId, TurnId};
use rustx_model::context::contribution::ContributionStart;
use rustx_transcript::message::types::{ContributionEmission, MessageBlock, UserMessageBlock};
use std::sync::Arc;
#[cfg(any(test, feature = "test-hooks"))]
use std::sync::atomic::Ordering;
use {
    crate::{EventPage, StoreError},
    rustx_transcript::durable::canonical::TranscriptCursor,
};

/// Valid only for contiguous appends inside the reserving write transaction.
pub(super) struct JournalTail {
    pub through: i64,
    pub pending_count: usize,
    pub user_paused: bool,
    pub received: u64,
    pub inherited: bool,
    pub(super) mutation: u64,
    parent_position: Option<u64>,
    seed_transcript: Option<u64>,
    pub has_stop: bool,
    pub next_position: u64,
    pub surface_revision: u64,
    pub(super) trace_total: u64,
    pub(super) transcript: u64,
    pub(super) transcript_count: u64,
    active: Option<AttemptId>,
    active_since: Option<u64>,
    pub(super) closed_turn: i64,
    pub(super) last_closed_start: u64,
    pub(super) turn_ordinal: u64,
    pub(super) branch_turn_rank: u64,
    pub(super) branch_excluded: u64,
    pub(super) branch_rank_start: Option<u64>,
    pub(super) conversation_row: i64,
    pub(super) conversation_key: String,
}

impl JournalTail {
    /// Only after an append. Before the first insert the reserved global
    /// position can belong to a different Conversation.
    pub(super) fn cut(
        &self,
        db: &Connection,
        id: &ConversationId,
    ) -> Result<crate::observation::ObservationReadCut, StoreError> {
        let coords = super::reading::ConversationCoordinates {
            event_seq: sequence_from_i64(self.through)?,
            trace_total: self.trace_total,
            transcript: self.transcript,
            mutation: self.mutation,
            surface_revision: self.surface_revision,
            transcript_count: self.transcript_count,
            parent_position: self.parent_position,
            inbound_seq: self.received,
            pending_count: self.pending_count as u64,
            seed: self
                .seed_transcript
                .map(|transcript| super::reading::InheritedCoordinates { transcript }),
        };
        Ok(super::observation::from_read(coords.resolve(
            db,
            id,
            self.next_position - 1,
        )?))
    }

    pub(super) fn display(&mut self, cursor: Option<TranscriptCursor>) {
        if let Some(cursor) = cursor {
            self.transcript = cursor.get();
            self.transcript_count += 1;
        }
    }

    pub(super) fn tool(
        &mut self,
        db: &super::WriteTx<'_, '_>,
        owner: &RuntimeEventEnvelope,
        event: RuntimeEvent,
        occurrence: Option<rustx_events::types::ToolObservationOccurrence>,
        resume: Option<&crate::work::ToolResume>,
    ) -> Result<RuntimeEventEnvelope, StoreError> {
        let intent = RuntimeEventEnvelope {
            event_id: EventId::new(""),
            observation: None,
            tool_occurrence: occurrence,
            event,
            ..owner.clone()
        };
        let mut committed = self.insert(db, intent, Append::Tool)?;
        super::work::register_call(db, &committed.event, resume)?;
        if let Some(batch) = owner
            .observation
            .as_ref()
            .and_then(|value| value.get::<crate::observation::NativeObservationBatch>())
            && let Some(header) = committed.witness
        {
            let mut cut = batch.read_cut.clone();
            cut.read.journal = committed.event.sequence;
            cut.read.through = self.next_position - 1;
            committed.event.observation =
                observation_receipt::single_witness(db, cut, header, &committed.event)
                    .map(EphemeralObservation::new);
        }
        Ok(committed.event)
    }

    pub(super) fn batched(
        &mut self,
        store: &Session,
        transaction: &super::WriteTx<'_, '_>,
        event: RuntimeEventEnvelope,
        append: Append<'_>,
    ) -> Result<PersistedEvent, StoreError> {
        append.validate(&store.conn, transaction, &store.conversation_id, &event)?;
        self.append(transaction, event, append)
    }

    pub(super) fn stage(
        &mut self,
        store: &Session,
        transaction: &super::WriteTx<'_, '_>,
        event: RuntimeEventEnvelope,
        append: Append<'_>,
    ) -> Result<PersistedEvent, StoreError> {
        append.validate(&store.conn, transaction, &store.conversation_id, &event)?;
        self.insert(transaction, event, append)
    }

    fn append(
        &mut self,
        transaction: &super::WriteTx<'_, '_>,
        event: RuntimeEventEnvelope,
        append: Append<'_>,
    ) -> Result<PersistedEvent, StoreError> {
        let mut persisted = self.insert(transaction, event, append)?;
        super::work::commit(transaction, &persisted.event, self, append)?;
        if transaction.observed && append.single_receipt() {
            let event = &mut persisted.event;
            event.observation = persisted
                .witness
                .as_ref()
                .and_then(|header| {
                    observation_receipt::single_witness(
                        transaction,
                        self.cut(transaction, &event.conversation_id).ok()?,
                        header.clone(),
                        event,
                    )
                })
                .map(EphemeralObservation::new);
        }
        Ok(persisted)
    }

    fn insert(
        &mut self,
        transaction: &super::WriteTx<'_, '_>,
        mut event: RuntimeEventEnvelope,
        append: Append<'_>,
    ) -> Result<PersistedEvent, StoreError> {
        if let RuntimeEvent::InboundTurnAdopted { message_ids } = &event.event {
            let Append::Adoption { submitted, .. } = append else {
                return Err(StoreError::InvalidReference(
                    "adoption requires an inbound batch".into(),
                ));
            };
            self.mutation += 1;
            if let Some(sequence) = submitted {
                self.received = sequence;
            } else {
                self.pending_count = self
                    .pending_count
                    .checked_sub(message_ids.len())
                    .ok_or_else(|| storage("adoption exceeds pending input"))?;
            }
        }
        let sequence = self
            .through
            .checked_add(1)
            .ok_or_else(|| storage("event sequence exhausted"))?;
        let position = self.next_position;
        if event.event_id.as_str().is_empty() {
            event.event_id = EventId::new(format!("{}-event-{sequence}", event.conversation_id));
        }
        event.sequence = sequence_from_i64(sequence)?;
        let terminals = if matches!(append, Append::Tool)
            || matches!(event.event, RuntimeEvent::ContextContributionEmitted { .. })
        {
            [None, None]
        } else {
            close_scopes(transaction, self, &event)?
        };
        let record = if let Append::Message(message) = append {
            Some(message.record(transaction)?)
        } else if let Append::Checkpoint(checkpoint) = append {
            if checkpoint.covered >= position
                || checkpoint.activation.origin.completed_journal.0 != event.sequence
            {
                return Err(storage("invalid completion head coordinates"));
            }
            Some(super::projection::encode_head(
                checkpoint.activation,
                checkpoint.operation_fingerprint,
                super::observation::cut(transaction, &event.conversation_id)
                    .ok()
                    .map(|mut cut| {
                        // Completion advances the journal only. Retain its coordinates
                        // with the operation so retries never use a later pending cut.
                        cut.read.through = position;
                        cut.read.journal = event.sequence;
                        cut
                    }),
            )?)
        } else {
            None
        };
        let entry = event_insert::Entry {
            start: self
                .active_since
                .filter(|_| self.active == event.attempt_id),
            append,
            terminals,
            position,
            record,
            trace_total: self.trace_total,
            transcript_rank: self.transcript_count + 1,
        };
        let inserted = event_insert::append(transaction, &mut event, &entry, self)?;
        if let RuntimeEvent::AttemptStarted { attempt_id } = &event.event {
            self.active = Some(attempt_id.clone());
            self.active_since = Some(event.sequence);
            self.closed_turn = 0;
        } else if matches!(event.event, RuntimeEvent::TurnCompleted)
            && self.active.is_some()
            && self.active == event.attempt_id
            && let Some(turn) = event.turn_id.as_ref().and_then(turn_number)
        {
            self.closed_turn = turn;
        }
        self.through = sequence;
        self.next_position += 1;
        Ok(PersistedEvent {
            event,
            transcript_cursor: inserted.transcript_cursor,
            witness: inserted.witness,
        })
    }
}

macro_rules! tail_columns {
    () => {
        "c.event_seq, COALESCE((SELECT id FROM entries ORDER BY id DESC LIMIT 1),0)+1,
         c.trace_total,c.active_attempt,c.closed_turn,
         c.surface_revision,c.active_since,c.pending_count,
         coalesce(c.record->>'$.parent_ledger',0)>0,c.inbound_seq,
         c.stop_boundary IS NOT NULL,c.record->>'$.admission_pause' IS 'user',
         c.transcript,c.transcript_count,
         c.mutation,c.record->>'$.parent_position',c.record->>'$.seed.transcript',
         c.last_closed_start,
         CASE WHEN c.turn_ordinal>0 THEN c.turn_ordinal ELSE coalesce(c.record->>'$.seed.turns',0) END,
         c.branch_turn_rank,c.branch_excluded,c.branch_rank_start,c.id,c.key"
    };
}
pub(super) use tail_columns;

impl JournalTail {
    pub(super) fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            through: row.get(0)?,
            next_position: row.get(1)?,
            trace_total: row.get(2)?,
            active: row.get::<_, Option<String>>(3)?.map(AttemptId::new),
            closed_turn: row.get(4)?,
            surface_revision: row.get(5)?,
            active_since: row.get(6)?,
            pending_count: row.get(7)?,
            inherited: row.get(8)?,
            received: row.get(9)?,
            has_stop: row.get(10)?,
            user_paused: row.get(11)?,
            transcript: row.get(12)?,
            transcript_count: row.get(13)?,
            mutation: row.get(14)?,
            parent_position: row.get(15)?,
            seed_transcript: row.get(16)?,
            last_closed_start: row.get(17)?,
            turn_ordinal: row.get(18)?,
            branch_turn_rank: row.get(19)?,
            branch_excluded: row.get(20)?,
            branch_rank_start: row.get(21)?,
            conversation_row: row.get(22)?,
            conversation_key: row.get(23)?,
        })
    }
}

pub(super) fn read_tail(
    transaction: &Transaction<'_>,
    conversation_id: &ConversationId,
) -> Result<JournalTail, StoreError> {
    transaction
        .query_row_cached(
            concat!(
                "SELECT ",
                tail_columns!(),
                " FROM conversations c WHERE c.id=rustx_conversation_row() AND c.key=?1"
            ),
            [conversation_id.as_str()],
            JournalTail::from_row,
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("reserve Journal entry: {error}"))
        })
}

pub(super) fn decode_journal_row(
    row: &rusqlite::Row<'_>,
    conversation_id: &ConversationId,
) -> Result<RuntimeEventEnvelope, StoreError> {
    let event = super::event_envelope::decode_row(row, 0, conversation_id.as_str())?;
    if event.conversation_id != *conversation_id {
        return Err(StoreError::InvalidReference(
            "Event Journal row metadata disagrees with its envelope".to_owned(),
        ));
    }
    Ok(event)
}

impl crate::SessionReader {
    pub fn inherited_addresses(&self) -> Result<crate::reading::InheritedAddresses, StoreError> {
        let connection = self.lock()?;
        super::lineage::inherited_addresses(&connection, &self.conversation_id)
    }
    /// Private executable Agent authority, never copied into public history or events.
    pub fn load_agent_authority(
        &self,
        agent_id: &rustx_identity::AgentId,
    ) -> Result<crate::journal::PrivateAgentAuthority, StoreError> {
        let connection = self.lock()?;
        let document = crate::records::documents::read_document(
            &connection,
            self.conversation_id.as_str(),
            AUTHORITY_KIND,
            agent_id.as_str(),
        )?;
        let encoded = document.ok_or_else(|| storage("missing admitted Agent authority"))?;
        serde_json::from_str(&encoded.content)
            .map_err(|_| storage("decode private Agent authority"))
    }
}
impl Session {
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn admit_agent_fixture(
        &self,
        event: RuntimeEventEnvelope,
        authority: &crate::journal::PrivateAgentAuthority,
    ) -> Result<RuntimeEventEnvelope, StoreError> {
        self.commit_fact(event, Some(authority))
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn append_fixture_event(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, StoreError> {
        if requires_specialized_transition(&event.event)
            || matches!(
                &event.event,
                RuntimeEvent::CompactionStarted {
                    mode: rustx_events::context::operation::CompactionMode::Proactive,
                    ..
                }
            )
            || (event.event.is_auxiliary_model_request()
                && matches!(
                    event.event,
                    RuntimeEvent::ModelRequestCompleted { .. }
                        | RuntimeEvent::ModelRequestFailed { .. }
                ))
        {
            return Err(StoreError::InvalidReference(
                "this event kind must use its specialized durable transition".to_owned(),
            ));
        }
        self.commit_fact(event, None)
    }
    /// Allocates the next Session-wide Job handle and appends the
    /// `BackgroundExecutionCommitted` fact built for it in one transaction.
    pub fn append_background_ownership(
        &self,
        ownership: crate::journal::BackgroundOwnership,
    ) -> Result<RuntimeEventEnvelope, StoreError> {
        self.allocate_background_ownership(ownership)
    }
    /// Commits an attempt's admission and its first logical turn together.
    /// The two facts retain their native order and share one observation
    /// receipt. Later turns advance under the admitted attempt.
    pub fn commit_attempt_first_turn(
        &self,
        attempt: RuntimeEventEnvelope,
        turn: RuntimeEventEnvelope,
    ) -> Result<[RuntimeEventEnvelope; 2], StoreError> {
        attempt_start::commit(self, attempt, turn)
    }

    /// Atomically persists a `WorkflowStarted` Event Journal fact together with
    /// its immutable admission-bound definition snapshot and run binding.
    pub fn publish_workflow_start(
        &self,
        event: RuntimeEventEnvelope,
        snapshot: &crate::workflow::snapshot::WorkflowRunDefinitionSnapshot,
    ) -> Result<RuntimeEventEnvelope, StoreError> {
        let RuntimeEvent::WorkflowStarted {
            workflow_id,
            run_id,
            ..
        } = &event.event
        else {
            return Err(StoreError::InvalidReference(
                "publish_workflow_start requires a WorkflowStarted event".to_owned(),
            ));
        };
        if workflow_id != &snapshot.workflow_id || run_id.conversation_id != self.conversation_id {
            return Err(StoreError::InvalidReference(
                "WorkflowStarted event disagrees with snapshot or conversation identity".to_owned(),
            ));
        }
        let run_id = run_id.clone();
        let snapshot = snapshot.clone();
        let owner = self.clone();
        let (persisted, fresh) = self.write_batch(move |transaction| {
            if let Some(existing) = find_event_by_id(transaction, &event.event_id)? {
                if same_event_ignoring_sequence(&existing, &event) {
                    super::workflow_documents::verify_idempotent_binding(
                        transaction,
                        &owner.conversation_id,
                        existing.sequence,
                        &run_id,
                        &snapshot,
                    )?;
                    return Ok((existing, false));
                }
                return Err(StoreError::TerminalViolation(
                    "WorkflowStarted retry conflicts with its durable fact".to_owned(),
                ));
            }
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&owner.fail_event_remaining) {
                return Err(storage("fault injected: WorkflowStarted event commit"));
            }
            process_death::reach("before:workflow_start");
            let persisted =
                persist_event_tx(&owner.conn, transaction, &owner.conversation_id, event)?;
            process_death::reach("after:workflow_start_event_before_snapshot");
            super::workflow_documents::publish_in_tx(
                transaction,
                &owner.conversation_id,
                persisted.event.sequence,
                &run_id,
                &snapshot,
            )?;
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&owner.fail_workflow_snapshot_remaining) {
                return Err(storage(
                    "fault injected: workflow snapshot commit rolled back",
                ));
            }

            Ok((persisted.event, true))
        })?;
        if fresh {
            process_death::reach("after:workflow_start");
        }
        Ok(persisted)
    }
    /// Commits a sealed Workflow delivery and its transcript entry once per
    /// invocation. An exact retry returns the original fact even after cancellation.
    pub fn commit_workflow_delivery(
        &self,
        event: RuntimeEventEnvelope,
        cancelled: Box<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<RuntimeEventEnvelope, StoreError> {
        workflow_delivery::commit(self, event, cancelled)
    }
    /// Atomically admit a proactive Compaction Started fact and its initial
    /// operation status; neither fact may be visible without the other.
    pub fn append_compaction_admission(
        &self,
        started: RuntimeEventEnvelope,
        status: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, RuntimeEventEnvelope), StoreError> {
        use rustx_events::context::operation::{CompactionMode, CompactionOperationPhase};
        let valid = matches!(
            (&started.event, &status.event),
            (
                RuntimeEvent::CompactionStarted { operation_id, mode: CompactionMode::Proactive },
                RuntimeEvent::CompactionOperationUpdated { status }
            ) if operation_id == &status.operation_id
                && status.admission_generation > 0
                && status.phase == CompactionOperationPhase::Generating
                && status.waiting_attempt_id.is_none()
                && status.accepted_fragments == 0
                && status.diagnostic.is_none()
        );
        if !valid
            || started.conversation_id != status.conversation_id
            || started.timestamp != status.timestamp
            || started.attempt_id.is_some()
            || started.turn_id.is_some()
            || status.attempt_id.is_some()
            || status.turn_id.is_some()
        {
            return Err(StoreError::InvalidReference(
                "proactive compaction admission requires one matching initial status".into(),
            ));
        }
        let owner = self.clone();
        let events = self.write_batch(move |transaction| {
            let started =
                persist_event_tx(&owner.conn, transaction, &owner.conversation_id, started)?.event;
            #[cfg(test)]
            if Self::consume(&owner.fail_event_remaining) {
                return Err(storage("fault injected between proactive admission facts"));
            }
            let status =
                persist_event_tx(&owner.conn, transaction, &owner.conversation_id, status)?.event;
            process_death::reach("before:compaction_admission");

            Ok((started, status))
        })?;
        process_death::reach("after:compaction_admission");
        Ok(events)
    }
    /// Commits a non-success Workflow-owned child terminal fact without a
    /// parent inbound notification. Successful Workflow terminals must use
    /// [`crate::Session::commit_workflow_agent_terminal`] so their value
    /// and lifecycle fact cannot split across durable transitions.
    pub fn commit_subagent_terminal(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, StoreError> {
        if !matches!(
            &event.event,
            RuntimeEvent::SubagentTerminalSettled {
                state: rustx_events::types::SubagentTerminalState::Failed
                    | rustx_events::types::SubagentTerminalState::TimedOut
                    | rustx_events::types::SubagentTerminalState::LimitExceeded
                    | rustx_events::types::SubagentTerminalState::Cancelled
                    | rustx_events::types::SubagentTerminalState::Interrupted,
                ..
            }
        ) {
            return Err(StoreError::InvalidReference(
                "a direct Workflow child terminal transition accepts only non-success states"
                    .to_owned(),
            ));
        }
        let _ownership = self.ownership_transition(&event.event)?;
        let owner = self.clone();
        let (persisted, fresh) = self.write_batch(move |transaction| {
            if let Some(existing) = find_event_by_id(transaction, &event.event_id)? {
                if same_event_ignoring_sequence(&existing, &event) {
                    return Ok((existing, false));
                }
                return Err(StoreError::TerminalViolation(
                    "Workflow child terminal retry conflicts with its durable fact".to_owned(),
                ));
            }
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&owner.fail_event_remaining) {
                return Err(storage("fault injected: Workflow child terminal commit"));
            }
            process_death::reach_event("before:workflow_child_terminal", &event.event);
            let persisted =
                persist_event_tx(&owner.conn, transaction, &owner.conversation_id, event)?;

            Ok((persisted.event, true))
        })?;
        if fresh {
            process_death::reach_event("after:workflow_child_terminal", &persisted.event);
        }
        Ok(persisted)
    }
    /// Commits a successful Workflow Agent's structured value and its native
    /// `SubagentTerminalSettled` lifecycle fact in one durable transaction.
    /// This specialized transition is the Workflow terminal boundary: it
    /// records execution evidence without creating a parent message or a
    /// durable `settled -> delivered` state.
    #[allow(clippy::too_many_lines)]
    pub fn commit_workflow_agent_terminal(
        &self,
        terminal: RuntimeEventEnvelope,
        output: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, RuntimeEventEnvelope), StoreError> {
        let valid_pair = matches!(
            (&terminal.event, &output.event),
            (
                RuntimeEvent::SubagentTerminalSettled {
                    subagent_id: terminal_subagent,
                    state: rustx_events::types::SubagentTerminalState::Succeeded,
                    physical_settlement_proven: true,
                    ..
                },
                RuntimeEvent::WorkflowAgentOutputCommitted {
                    subagent_id: output_subagent,
                    ..
                }
            ) if terminal_subagent == output_subagent
        );
        if !valid_pair {
            return Err(StoreError::InvalidReference(
                "the Workflow terminal transaction requires one matching physically settled successful child terminal and output fact".to_owned(),
            ));
        }
        if terminal.conversation_id != output.conversation_id
            || terminal.timestamp != output.timestamp
        {
            return Err(StoreError::InvalidReference(
                "the Workflow terminal facts must share conversation and timestamp identity"
                    .to_owned(),
            ));
        }

        let _ownership = self.ownership_transition(&terminal.event)?;
        let store = self.clone();
        let (terminal, output, retried) = self.write_batch(move |transaction| {
            validate_event_reference(transaction, &output)?;
            let existing_terminal = find_event_by_id(transaction, &terminal.event_id)?;
            let existing_output = find_event_by_id(transaction, &output.event_id)?;
            match (existing_terminal, existing_output) {
                (Some(existing_terminal), Some(existing_output)) => {
                    if !same_event_ignoring_sequence(&existing_terminal, &terminal)
                        || !same_event_ignoring_sequence(&existing_output, &output)
                    {
                        return Err(StoreError::InvalidReference(
                            "Workflow terminal retry conflicts with its durable facts".to_owned(),
                        ));
                    }
                    Ok((existing_terminal, existing_output, true))
                }
                (Some(_), None) | (None, Some(_)) => Err(StoreError::TerminalViolation(
                    "Workflow terminal facts are only valid as an atomic pair".to_owned(),
                )),
                (None, None) => {
                    let mut persisted_terminal = persist_event_tx_deferred(
                        &store.conn,
                        transaction,
                        &store.conversation_id,
                        terminal,
                    )?;
                    let mut persisted_output = persist_event_tx_deferred(
                        &store.conn,
                        transaction,
                        &store.conversation_id,
                        output,
                    )?;
                    #[cfg(any(test, feature = "test-hooks"))]
                    if Self::consume(&store.fail_event_remaining) {
                        return Err(storage("fault injected: Workflow terminal commit"));
                    }
                    let shared = observation_receipt::workflow_terminal(
                        transaction,
                        &store,
                        &persisted_terminal.event,
                        &persisted_output.event,
                    )
                    .map(EphemeralObservation::new);
                    persisted_terminal.event.observation.clone_from(&shared);
                    persisted_output.event.observation = shared;
                    process_death::reach_event(
                        "before:workflow_terminal",
                        &persisted_output.event.event,
                    );
                    Ok((persisted_terminal.event, persisted_output.event, false))
                }
            }
        })?;
        if !retried {
            process_death::reach_event("after:workflow_terminal", &output.event);
        }
        Ok((terminal, output))
    }
    /// Commits one interaction audit event and returns the transcript
    /// position allocated in the same durable transaction.
    pub fn append_interaction_audit(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), StoreError> {
        if !matches!(
            event.event,
            RuntimeEvent::InteractionRequested { .. } | RuntimeEvent::InteractionSettled { .. }
        ) {
            return Err(StoreError::InvalidReference(
                "the interaction audit transition accepts only interaction facts".to_owned(),
            ));
        }
        let owner = self.clone();
        let (persisted, cursor) = self.write_batch(move |transaction| {
            let persisted =
                persist_event_tx(&owner.conn, transaction, &owner.conversation_id, event)?;
            let transcript_cursor = persisted.transcript_cursor.ok_or_else(|| {
                StoreError::InvalidReference(
                    "interaction audit did not receive a transcript cursor".to_owned(),
                )
            })?;
            process_death::reach_event("before:interaction", &persisted.event.event);

            Ok((persisted.event, transcript_cursor))
        })?;
        process_death::reach_event("after:interaction", &persisted.event);
        Ok((persisted, cursor))
    }
    /// Commits one Session-level configuration change fact, with the exact
    /// effective instructions and installed catalog as that fact's retained
    /// content, and returns the transcript position allocated in the same
    /// durable transaction.
    pub fn append_configuration_change(
        &self,
        event: RuntimeEventEnvelope,
        instructions: &str,
        catalog: &str,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), StoreError> {
        if !matches!(event.event, RuntimeEvent::ConfigurationApplied { .. })
            || event.attempt_id.is_some()
            || event.turn_id.is_some()
        {
            return Err(StoreError::InvalidReference(
                "the configuration change transition accepts only Session-level change facts"
                    .to_owned(),
            ));
        }
        let instructions = instructions.to_owned();
        let catalog = catalog.to_owned();
        let owner = self.clone();
        self.write_batch(move |transaction| {
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&owner.fail_event_remaining) {
                return Err(storage("fault injected: configuration change commit"));
            }
            let persisted =
                persist_event_tx(&owner.conn, transaction, &owner.conversation_id, event)?;
            let transcript_cursor = persisted.transcript_cursor.ok_or_else(|| {
                StoreError::InvalidReference(
                    "configuration change did not receive a transcript cursor".to_owned(),
                )
            })?;
            for (field, text) in [("instructions", instructions), ("catalog", catalog)] {
                super::content::pages::store(
                    transaction,
                    &format!("config/{}/{field}", persisted.event.sequence),
                    text.as_bytes(),
                )?;
            }

            Ok((persisted.event, transcript_cursor))
        })
    }
    /// Atomically install the leaf Journal observer and capture its initial prefix.
    pub fn observe_journal(
        &self,
        observer: Arc<dyn crate::presentation::JournalObserver>,
    ) -> Result<u64, StoreError> {
        let connection = self.lock()?;
        let through = journal_prefix(&connection)?;
        *self.journal_observer.lock().expect("Journal observer lock") = Some((observer, through));
        Ok(through)
    }
}
impl crate::SessionReader {
    /// Latest committed Journal position, read without enumerating history.
    pub fn presentation_frontier(&self) -> Result<u64, StoreError> {
        let value: i64 = self
            .lock()?
            .query_row(
                "SELECT COALESCE(MAX(wire_sequence), 0) FROM conversation_entries WHERE wire_sequence IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, "presentation frontier failed"))?;
        sequence_from_i64(value)
    }
    /// Indexed, bounded execution-fact reads for presentation consumers.
    /// `before` is exclusive; `through` fixes a durable read cut. This is an
    /// internal Journal query, never a public cursor or a semantic authority.
    pub fn read_presentation_events(
        &self,
        query: &crate::presentation::FactQuery,
    ) -> Result<Vec<RuntimeEventEnvelope>, StoreError> {
        read_presentation_at(&*self.lock()?, &self.conversation_id, query)
    }
}
impl Session {
    pub(crate) fn claim_interruption(
        &self,
        attempt: &AttemptId,
        previous: u32,
        next: u32,
        observers: Option<String>,
    ) -> Result<Option<Box<crate::hooks::HookOccurrence>>, StoreError> {
        let attempt = attempt.clone();
        let store = self.clone();
        self.write_batch(move |transaction| {
            let changed = transaction
                .execute_cached(
                    "UPDATE conversations SET interrupted_runs=?1 WHERE id=rustx_conversation_row()
                 AND active_attempt=?2 AND interrupted_runs=?3",
                    params![next, attempt.as_str(), previous],
                )
                .map_err(|error| sqlite_error(&error, error.to_string()))?;
            if changed != 1 {
                return Err(StoreError::TerminalViolation(
                    "execution already claimed".into(),
                ));
            }
            match observers {
                Some(key) => super::hooks::resume_observers(&store, transaction, &key),
                None => Ok(None),
            }
        })
    }

    pub(crate) fn schedule_interrupted_retry(
        &self,
        failed: crate::stream::FailedRequest,
    ) -> Result<(), StoreError> {
        let owner = self.clone();
        self.write_batch(move |transaction| {
            persist_event_tx_deferred(
                &owner.conn,
                transaction,
                &owner.conversation_id,
                failed.failure,
            )?;
            process_death::reach("before:restart_retry_schedule");
            persist_event_tx_deferred(
                &owner.conn,
                transaction,
                &owner.conversation_id,
                failed.retry.expect("retry scheduled"),
            )?;
            Ok(())
        })?;
        process_death::reach("after:restart_retry_schedule");
        Ok(())
    }
}
impl crate::SessionReader {
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn open_work(&self) -> Result<crate::work::OpenWork, StoreError> {
        self.leases(true)
    }
    pub(crate) fn leases(&self, foreground: bool) -> Result<crate::work::OpenWork, StoreError> {
        self.read_transaction(|tx| super::work::leases(tx, foreground))
    }
    /// Reads a bounded Event Journal page in stable sequence order.
    pub fn read_events(
        &self,
        after_sequence: Option<u64>,
        limit: usize,
    ) -> Result<EventPage, StoreError> {
        let connection = self.lock()?;
        let after = after_sequence.unwrap_or(0);
        let limit = i64::try_from(limit).map_err(|_| storage("event page limit is too large"))?;
        let mut statement = connection
            .prepare_cached(concat!(
                "SELECT ",
                "wire_sequence,wire_conversation_id,event_id,attempt_num,attempt_id,turn_num,turn_id,event_timestamp,event_json",
                " FROM entries INDEXED BY entries_wire WHERE conversation_id=rustx_conversation_row() AND wire_sequence > ?1 ORDER BY wire_sequence LIMIT ?2",
            ))
            .map_err(|error| crate::sqlite::sqlite_error(&error, format!("event page: {error}")))?;
        let mut rows = statement.query(params![after, limit]).map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("event page query: {error}"))
        })?;
        let mut events = Vec::new();
        let mut next = None;
        while let Some(row) = rows.next().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("event page row: {error}"))
        })? {
            let event = decode_journal_row(row, &self.conversation_id)?;
            let sequence = event.sequence;
            events.push(event);
            next = Some(sequence);
        }
        Ok(EventPage {
            events,
            next_sequence: next,
        })
    }
}

pub(super) fn read_presentation_at(
    connection: &Connection,
    conversation: &ConversationId,
    query: &crate::presentation::FactQuery,
) -> Result<Vec<RuntimeEventEnvelope>, StoreError> {
    let statements = if let crate::presentation::FactScope::Attempt(attempt) = &query.scope
        && super::event_envelope::parse_attempt_key(conversation.as_str(), Some(attempt)).0.is_none()
    {
        let direction = if query.ascending { "ASC" } else { "DESC" };
        let env_cols = super::event_envelope::prefixed_envelope_columns("e");
        let mut stmts = Vec::new();
        for kind in &query.kinds {
            let kind_code = super::event_kind_key::code_for_name(kind).unwrap_or(-1);
            let sql = format!(
                "SELECT {env_cols} FROM event_refs r \
                 CROSS JOIN entries e INDEXED BY entries_wire \
                   ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence \
                 WHERE r.conversation_id=rustx_conversation_row() \
                 AND r.scope_kind={} AND r.ref_key=?3 \
                 AND r.wire_sequence>?5 AND r.wire_sequence<=?1 AND r.wire_sequence<?2 \
                 AND r.kind_code=?4 \
                 ORDER BY r.wire_sequence {direction} LIMIT ?6",
                super::event_envelope::ref_scope::NON_CANONICAL_ATTEMPT
            );
            let params = vec![
                rusqlite::types::Value::Integer(seq_to_i64(query.through)?),
                rusqlite::types::Value::Integer(seq_to_i64(
                    query.before.unwrap_or(query.through.saturating_add(1)),
                )?),
                rusqlite::types::Value::Text(attempt.to_string()),
                rusqlite::types::Value::Integer(kind_code),
                rusqlite::types::Value::Integer(seq_to_i64(query.after)?),
                rusqlite::types::Value::Integer(
                    i64::try_from(query.limit).map_err(|_| storage("fact limit"))?,
                ),
            ];
            stmts.push((sql, params));
        }
        stmts
    } else {
        presentation_statements(query)?
    };
    let mut events: Vec<RuntimeEventEnvelope> = Vec::new();
    for (sql, params) in statements {
        let mut statement = connection.prepare(&sql).map_err(|error| {
            crate::sqlite::sqlite_error(&error, "presentation query preparation failed")
        })?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(params))
            .map_err(|error| crate::sqlite::sqlite_error(&error, "presentation query failed"))?;
        while let Some(row) = rows
            .next()
            .map_err(|error| crate::sqlite::sqlite_error(&error, "presentation row failed"))?
        {
            let event = decode_journal_row(row, conversation)?;
            events.push(event);
        }
    }
    events.sort_by_key(|event| event.sequence);
    if !query.ascending {
        events.reverse();
    }
    events.truncate(query.limit);
    if matches!(query.scope, crate::presentation::FactScope::AgentRequest) {
        for event in &events {
            validate_primary_request_owner_event(connection, event)?;
        }
    }
    Ok(events)
}

/// The `documents` kind that owns one admitted Agent's private authority.
pub const AUTHORITY_KIND: &str = "authority";

pub struct PersistedEvent {
    pub event: RuntimeEventEnvelope,
    pub transcript_cursor: Option<TranscriptCursor>,
    pub witness: Option<crate::observation::ObservationEventWitness>,
}

pub fn persist_agent_authority_tx(
    transaction: &Transaction<'_>,
    conversation_id: &ConversationId,
    event: &RuntimeEvent,
    authority: Option<&crate::journal::PrivateAgentAuthority>,
) -> Result<(), StoreError> {
    super::wait::admit_delegation(transaction, conversation_id, event)?;
    match (event, authority) {
        (
            RuntimeEvent::SubagentOwnershipCommitted {
                child_agent_id,
                child_conversation_id,
                subagent_id,
                expires_at,
                admitted_authority: Some(reference),
                ownership: rustx_events::types::SubagentOwnershipKind::Normal,
                ..
            },
            Some(authority),
        ) if reference == child_agent_id => {
            super::schema::bind_child(
                transaction,
                child_conversation_id,
                child_agent_id,
                subagent_id,
                *expires_at,
            )?;
            let encoded = serde_json::to_string(authority)
                .map_err(|_| storage("encode private Agent authority"))?;
            crate::records::documents::create_document_base(
                transaction,
                conversation_id.as_str(),
                AUTHORITY_KIND,
                child_agent_id.as_str(),
                None,
                &encoded,
            )?;
            Ok(())
        }
        (
            RuntimeEvent::SubagentOwnershipCommitted {
                admitted_authority: Some(_),
                ..
            },
            _,
        )
        | (_, Some(_)) => Err(StoreError::InvalidReference(
            "Agent admission requires matching private authority and public identity".to_owned(),
        )),
        (
            RuntimeEvent::SubagentOwnershipCommitted {
                child_agent_id,
                child_conversation_id,
                subagent_id,
                expires_at,
                ..
            },
            None,
        ) => super::schema::bind_child(
            transaction,
            child_conversation_id,
            child_agent_id,
            subagent_id,
            *expires_at,
        ),
        (_, None) => Ok(()),
    }
}

pub fn persist_event_tx(
    guard: &super::ConnectionOwner,
    transaction: &super::WriteTx<'_, '_>,
    conversation_id: &ConversationId,
    event: RuntimeEventEnvelope,
) -> Result<PersistedEvent, StoreError> {
    append_entry(guard, transaction, conversation_id, event, Append::Single)
}

pub fn persist_event_tx_deferred(
    guard: &super::ConnectionOwner,
    transaction: &super::WriteTx<'_, '_>,
    conversation_id: &ConversationId,
    event: RuntimeEventEnvelope,
) -> Result<PersistedEvent, StoreError> {
    append_entry(guard, transaction, conversation_id, event, Append::Batched)
}

#[derive(Clone, Copy)]
pub(crate) enum Append<'a> {
    Single,
    Compact,
    Retry(u64),
    Tool,
    Finishing(
        &'a rustx_events::types::ToolObservationOccurrence,
        Option<&'a MessageId>,
    ),
    Resumable(&'a MessageId, &'a crate::work::ToolResume),
    Batched,
    Adoption {
        prompt: Option<u64>,
        submitted: Option<u64>,
    },
    WorkflowCorrection,
    RejectedInput(u64),
    Request {
        through: u64,
    },
    Message(&'a super::canonical::ledger::PendingMessage<'a>),
    Checkpoint(&'a CheckpointCommit<'a>),
}

impl Session {
    pub(super) fn persist_request_start(
        &self,
        transaction: &super::WriteTx<'_, '_>,
        snapshot: &RequestSnapshot,
        timestamp: chrono::DateTime<chrono::Utc>,
        tail: &mut JournalTail,
        logical_step_origin: u64,
        staged: &[(&ContributionStart, &ContributionEmission)],
    ) -> Result<(PersistedEvent, Vec<RuntimeEventEnvelope>), StoreError> {
        let envelope = |event_id, event| RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id,
            sequence: 0,
            conversation_id: self.conversation_id.clone(),
            attempt_id: Some(snapshot.identity.attempt_id.clone()),
            turn_id: Some(snapshot.identity.turn.clone()),
            timestamp,
            event,
        };
        let start = envelope(
            EventId::new(""),
            RuntimeEvent::ModelRequestStarted {
                request_id: snapshot.request_id.clone(),
                model: snapshot.invocation.model.clone(),
                owner: ModelRequestOwner::Agent {
                    identity: snapshot.identity.clone(),
                },
            },
        );
        let through = tail
            .through
            .checked_add(i64::try_from(staged.len()).map_err(|_| StoreError::SequenceExhausted)?)
            .and_then(|seq| seq.checked_add(1))
            .ok_or(StoreError::SequenceExhausted)?;
        let persisted = tail.append(
            transaction,
            start,
            Append::Request {
                through: sequence_from_i64(through)?,
            },
        )?;
        if !snapshot.request_context_ids.is_empty() {
            transaction.depends_on(persisted.event.sequence, snapshot.history_cut.ledger.0);
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if self.consume_request_start_fault(RequestStartFaultOperation::AfterCompletionInsert) {
            return Err(storage("fault injected: after request-start event insert"));
        }
        let mut emissions = Vec::with_capacity(staged.len());
        for &(contribution, emission) in staged {
            let fact = envelope(
                contribution_emission_event_id(
                    &snapshot.request_id,
                    &contribution.producer,
                    emission,
                ),
                RuntimeEvent::ContextContributionEmitted {
                    producer: contribution.producer.clone(),
                    request_id: snapshot.request_id.clone(),
                    message_id: contribution.message_id.clone(),
                    emission: emission.clone(),
                    logical_step_origin,
                },
            );
            let emitted = tail.append(transaction, fact, Append::Batched)?.event;
            #[cfg(any(test, feature = "test-hooks"))]
            if self.consume_request_start_fault(
                RequestStartFaultOperation::AfterContributionEventInsert,
            ) {
                return Err(storage(
                    "fault injected: after contribution emission event insert",
                ));
            }
            transaction.depends_on(emitted.sequence, snapshot.history_cut.ledger.0);
            emissions.push(emitted);
        }
        Ok((persisted, emissions))
    }
}

pub(crate) struct CheckpointCommit<'a> {
    pub activation: &'a rustx_model::context::checkpoint::ProjectionActivation,
    pub candidate: &'a rustx_model::context::checkpoint::CheckpointCandidate,
    pub fingerprint: &'a str,
    pub operation_fingerprint: &'a str,
    pub covered: u64,
}

pub(super) fn persist_checkpoint_event(
    mut tail: JournalTail,
    guard: &super::ConnectionOwner,
    transaction: &super::WriteTx<'_, '_>,
    conversation: &ConversationId,
    event: RuntimeEventEnvelope,
    checkpoint: &CheckpointCommit<'_>,
) -> Result<PersistedEvent, StoreError> {
    let append = Append::Checkpoint(checkpoint);
    append.validate(guard, transaction, conversation, &event)?;
    tail.append(transaction, event, append)
}

impl<'a> Append<'a> {
    pub(super) fn message(self) -> Option<&'a super::canonical::ledger::PendingMessage<'a>> {
        match self {
            Self::Message(message) => Some(message),
            _ => None,
        }
    }

    fn single_receipt(self) -> bool {
        match self {
            Self::Single
            | Self::WorkflowCorrection
            | Self::Compact
            | Self::Retry(_)
            | Self::RejectedInput(_)
            | Self::Checkpoint(_)
            | Self::Resumable(..) => true,
            Self::Tool
            | Self::Finishing(..)
            | Self::Batched
            | Self::Adoption { .. }
            | Self::Request { .. }
            | Self::Message(_) => false,
        }
    }

    fn validate(
        self,
        guard: &super::ConnectionOwner,
        transaction: &super::WriteTx<'_, '_>,
        conversation_id: &ConversationId,
        event: &RuntimeEventEnvelope,
    ) -> Result<(), StoreError> {
        if event.conversation_id != *conversation_id {
            return Err(StoreError::ConversationIdMismatch {
                stored: conversation_id.clone(),
                requested: event.conversation_id.clone(),
            });
        }
        validate_event_identity(event)?;
        validate_compaction_status(transaction, event)?;
        validate_compaction_progress(transaction, event)?;
        validate_attempt_start_uniqueness(transaction, event)?;
        validate_agent_admission_reference(transaction, event)?;
        if let Self::Checkpoint(checkpoint) = self {
            let activation = checkpoint.activation;
            if !matches!(&event.event, RuntimeEvent::CompactionCompleted { checkpoint_id, activation_id, generation, .. }
            if checkpoint_id == &activation.checkpoint_id && activation_id == &activation.activation && *generation == activation_id.0)
                || activation.destination_installation.is_some()
                || activation.origin.conversation_id != *conversation_id
            {
                return Err(storage(
                    "completion differs from its atomic projection activation",
                ));
            }
        } else if !matches!(self, Self::Finishing(..))
            && !self
                .message()
                .is_some_and(super::canonical::ledger::PendingMessage::bound_tool)
        {
            reference::validate_append(
                transaction,
                Some(guard),
                event,
                self.message().map(|entry| entry.message),
            )?;
            if let RuntimeEvent::ModelRequestStarted { request_id, .. } = &event.event
                && find_request_start_event(transaction, request_id)?.is_some()
            {
                return Err(StoreError::InvalidReference(format!(
                    "request {request_id} already has a request-start fact"
                )));
            }
        }
        Ok(())
    }
}

pub(super) fn append_entry(
    guard: &super::ConnectionOwner,
    transaction: &super::WriteTx<'_, '_>,
    conversation_id: &ConversationId,
    event: RuntimeEventEnvelope,
    append: Append<'_>,
) -> Result<PersistedEvent, StoreError> {
    append.validate(guard, transaction, conversation_id, &event)?;
    if matches!(
        event.event,
        RuntimeEvent::AttemptCompleted { .. }
            | RuntimeEvent::AttemptCancelled { .. }
            | RuntimeEvent::AttemptTimedOut { .. }
            | RuntimeEvent::AttemptLimitExceeded { .. }
            | RuntimeEvent::AttemptFailed { .. }
    ) {
        super::inbox::append_unconsumed_results_to_queue(transaction)?;
        super::hooks::before_attempt_terminal(
            &super::hooks::HookJournal {
                guard,
                conversation_id,
            },
            transaction,
            &event.event,
        )?;
    }
    // Terminal hooks can append entries. Reserve only after they finish.
    read_tail(transaction, conversation_id)?.append(transaction, event, append)
}

pub fn validate_event_identity(envelope: &RuntimeEventEnvelope) -> Result<(), StoreError> {
    if let RuntimeEvent::CompactionOperationUpdated { status } = &envelope.event {
        status
            .validate()
            .map_err(|reason| StoreError::InvalidReference(reason.into()))?;
        if envelope.attempt_id.is_some() || envelope.turn_id.is_some() {
            return Err(StoreError::InvalidReference(
                "compaction operation status cannot belong to an attempt or turn".into(),
            ));
        }
    }
    if matches!(
        &envelope.event,
        RuntimeEvent::TurnStarted | RuntimeEvent::TurnCompleted
    ) && envelope.turn_id.is_none()
    {
        return Err(StoreError::InvalidReference(
            "turn lifecycle event has no turn identity".to_owned(),
        ));
    }
    let payload_attempt = match &envelope.event {
        RuntimeEvent::AttemptStarted { attempt_id }
        | RuntimeEvent::AttemptCompleted { attempt_id, .. }
        | RuntimeEvent::AttemptCancelled { attempt_id, .. }
        | RuntimeEvent::AttemptTimedOut { attempt_id }
        | RuntimeEvent::AttemptLimitExceeded { attempt_id, .. }
        | RuntimeEvent::AttemptFailed { attempt_id, .. } => Some(attempt_id),
        _ => None,
    };
    if let (Some(payload_attempt), Some(envelope_attempt)) =
        (payload_attempt, envelope.attempt_id.as_ref())
        && payload_attempt != envelope_attempt
    {
        return Err(StoreError::InvalidReference(
            "event envelope attempt identity disagrees with its typed payload".to_owned(),
        ));
    }
    Ok(())
}

fn validate_compaction_status(
    transaction: &Transaction<'_>,
    envelope: &RuntimeEventEnvelope,
) -> Result<(), StoreError> {
    if let RuntimeEvent::CompactionFailed { operation_id, .. }
    | RuntimeEvent::CompactionCancelled { operation_id }
    | RuntimeEvent::CompactionSkipped { operation_id } = &envelope.event
        && observation_state::has_compaction_status(transaction, operation_id)?
    {
        return Err(StoreError::InvalidReference(
            "proactive compaction requires an operation status for terminal settlement".into(),
        ));
    }
    let RuntimeEvent::CompactionOperationUpdated { status } = &envelope.event else {
        return Ok(());
    };
    if status.operation_id.as_str().len() > 256
        || status
            .triggering_attempt_id
            .as_ref()
            .is_some_and(|id| id.as_str().len() > 256)
        || status
            .waiting_attempt_id
            .as_ref()
            .is_some_and(|id| id.as_str().len() > 256)
    {
        return Err(StoreError::InvalidReference(
            "compaction status identity exceeds its bound".into(),
        ));
    }
    let started: bool = transaction.query_row(concat!("SELECT EXISTS(SELECT 1 FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=5 AND r.ref_key=?1 AND r.kind_code=", journal_key!(compaction_started), " AND json_extract(e.event_json,'$.mode')='proactive')"), [status.operation_id.as_str()], |row| row.get(0)).map_err(|e| storage(e.to_string()))?;
    if !started {
        return Err(StoreError::InvalidReference(
            "compaction status requires a proactive start".into(),
        ));
    }
    let closed =
        terminal_sequence(transaction, &format!("compaction:{}", status.operation_id))?.is_some();
    if closed
        && status.phase != rustx_events::context::operation::CompactionOperationPhase::Committed
    {
        return Err(StoreError::InvalidReference(
            "compaction lifecycle is already terminal".into(),
        ));
    }
    if status.accepted_fragments
        > super::projection::accepted_fragment_count(transaction, &status.operation_id)?
    {
        return Err(StoreError::InvalidReference(
            "compaction status exceeds accepted fragment facts".into(),
        ));
    }
    let recent = observation_state::latest_compaction_operations(
        transaction,
        u64::try_from(i64::MAX).expect("positive"),
    )?;
    if status.phase == rustx_events::context::operation::CompactionOperationPhase::Committed {
        let completed: bool = transaction.query_row(concat!("SELECT EXISTS(SELECT 1 FROM event_refs WHERE conversation_id=rustx_conversation_row() AND scope_kind=5 AND ref_key=?1 AND kind_code=", journal_key!(compaction_completed), ")"), [status.operation_id.as_str()], |row| row.get(0)).map_err(|e| storage(e.to_string()))?;
        if !completed {
            return Err(StoreError::InvalidReference(
                "committed status requires a completed compaction".into(),
            ));
        }
    }
    let matching = recent.iter().find(|old| {
        old.operation_id == status.operation_id
            && old.admission_generation == status.admission_generation
    });
    if let Some(old) = matching {
        use rustx_events::context::operation::CompactionOperationPhase as Phase;
        if old.phase.is_terminal()
            || status.accepted_fragments < old.accepted_fragments
            || old.triggering_attempt_id != status.triggering_attempt_id
            || matches!(old.phase, Phase::Ready)
                && matches!(status.phase, Phase::Generating | Phase::Retrying)
        {
            return Err(StoreError::InvalidReference(
                "invalid compaction status transition".into(),
            ));
        }
    } else if observation_state::has_compaction_status(transaction, &status.operation_id)?
        || recent
            .iter()
            .any(|old| old.admission_generation >= status.admission_generation)
    {
        return Err(StoreError::InvalidReference(
            "stale compaction admission".into(),
        ));
    }
    Ok(())
}

#[allow(
    clippy::too_many_lines,
    reason = "Validate complete progress authority in one transaction"
)]
fn validate_compaction_progress(
    transaction: &Transaction<'_>,
    envelope: &RuntimeEventEnvelope,
) -> Result<(), StoreError> {
    let RuntimeEvent::CompactionChunkAccepted {
        operation_id,
        accepted_fragments,
        source_manifest,
        generation,
    } = &envelope.event
    else {
        return Ok(());
    };
    if operation_id.as_str().is_empty()
        || operation_id.as_str().len() > 256
        || *accepted_fragments == 0
    {
        return Err(StoreError::InvalidReference(
            "invalid compaction progress identity or count".into(),
        ));
    }
    crate::context_resources::bounded_encoded_len(&envelope.event, 8 * 1024)?;
    let active = transaction.query_row_cached(
        concat!("SELECT EXISTS(SELECT 1 FROM event_refs WHERE conversation_id=rustx_conversation_row() AND scope_kind=5 AND ref_key=?1 AND kind_code=", journal_key!(compaction_started), ")"),
        [operation_id.as_str()], |row| row.get::<_, bool>(0),
    ).map_err(|error| storage(error.to_string()))?
        && terminal_sequence(transaction, &format!("compaction:{operation_id}"))?.is_none();
    if !active {
        return Err(StoreError::InvalidReference(
            "compaction progress requires its open operation".into(),
        ));
    }
    let previous: Option<Option<String>> = transaction.query_row(
        concat!("SELECT CASE WHEN octet_length(e.event_json)<=?2 THEN e.event_json END FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=5 AND r.ref_key=?1 AND r.kind_code=", journal_key!(compaction_chunk_accepted), " ORDER BY r.wire_sequence DESC LIMIT 1"),
        params![operation_id.as_str(), 16 * 1024], |row| row.get(0),
    ).optional().map_err(|error| storage(error.to_string()))?;
    let previous = match previous {
        None => None,
        Some(Some(text)) => Some(text),
        Some(None) => {
            return Err(StoreError::ResourceBoundExceeded(
                "previous compaction progress exceeds its bound".into(),
            ));
        }
    };
    let previous = previous
        .map(|text| decode::<RuntimeEvent>(&text, "compaction progress"))
        .transpose()?;
    let (previous_count, previous_manifest, previous_generation) =
        match previous.as_ref() {
            Some(RuntimeEvent::CompactionChunkAccepted {
                accepted_fragments,
                source_manifest,
                generation,
                ..
            }) => (
                *accepted_fragments,
                Some(source_manifest),
                generation.as_ref(),
            ),
            None => (0, None, None),
            _ => {
                return Err(StoreError::InvalidReference(
                    "invalid previous compaction progress".into(),
                ));
            }
        };
    crate::auxiliary::validate_compaction_advance(
        previous_count,
        previous_manifest,
        *accepted_fragments,
        source_manifest,
    )?;
    let reference = generation.as_ref().ok_or_else(|| {
        StoreError::InvalidReference(
            "accepted compaction progress requires a completed Summary generation".into(),
        )
    })?;
    if previous_generation.is_some_and(|prior| prior.call_id == reference.call_id) {
        return Err(StoreError::InvalidReference(
            "compaction progress cannot reuse a Summary Call".into(),
        ));
    }
    let used: bool = transaction.query_row(
        concat!("SELECT EXISTS(SELECT 1 FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=5 AND r.ref_key=?1 AND r.kind_code=", journal_key!(compaction_chunk_accepted), " AND json_extract(e.event_json,'$.generation.call_id')=?2)"),
        params![operation_id.as_str(), reference.call_id.as_str()], |row| row.get(0),
    ).map_err(|error| storage(error.to_string()))?;
    if used {
        return Err(StoreError::InvalidReference(
            "compaction progress cannot reuse a Summary Call".into(),
        ));
    }
    let limits = crate::context_resources::ResourceLimits::default();
    let mut remaining_bytes = limits.total_bytes;
    let mut call = super::auxiliary_lineage::progress_call(
        transaction,
        &envelope.conversation_id,
        operation_id,
        reference,
        &mut remaining_bytes,
    )?;
    let rustx_model::auxiliary::AuxiliaryInputEvidence::Compaction {
        source_manifest: expected,
        ..
    } = &call.input
    else {
        unreachable!()
    };
    if expected.as_ref() != Some(source_manifest) {
        return Err(StoreError::InvalidReference(
            "compaction progress ranges disagree with the Summary Call input".into(),
        ));
    }
    for _ in 0..=rustx_events::context::operation::COMPACTION_RECOVERY_LIMIT {
        let prior = match &call.input {
            rustx_model::auxiliary::AuxiliaryInputEvidence::Compaction {
                previous_summary, ..
            } => previous_summary.as_ref(),
            _ => None,
        };
        if prior == previous_generation {
            return Ok(());
        }
        let Some(prior) = prior else {
            return Err(StoreError::InvalidReference(
                "compaction progress does not continue its prior accepted Summary".into(),
            ));
        };
        if previous_generation.is_some_and(|accepted| accepted.call_id == prior.call_id) {
            return Err(StoreError::InvalidReference(
                "compaction progress changed the prior accepted Summary cut".into(),
            ));
        }
        call = super::auxiliary_lineage::progress_call(
            transaction,
            &envelope.conversation_id,
            operation_id,
            prior,
            &mut remaining_bytes,
        )?;
        if !matches!(&call.input, rustx_model::auxiliary::AuxiliaryInputEvidence::Compaction { source_manifest, .. } if source_manifest.is_none())
        {
            return Err(StoreError::InvalidReference(
                "intermediate Summary reduction contains unaccepted source ranges".into(),
            ));
        }
    }
    Err(StoreError::ResourceBoundExceeded(
        "compaction progress Summary chain exceeds its bound".into(),
    ))
}

/// An attempt identity starts exactly once in durable authority (Issue #12,
/// M9a).
///
/// `AttemptStarted` is the first event of every attempt, so its lifecycle key
/// cannot already exist. Rejecting a second start makes accidental identity
/// reuse — most importantly a process-local attempt ordinal reset after a
/// restart — a typed durable failure instead of two logical attempts sharing
/// one durable identity.
pub fn validate_attempt_start_uniqueness(
    transaction: &Transaction<'_>,
    envelope: &RuntimeEventEnvelope,
) -> Result<(), StoreError> {
    let RuntimeEvent::AttemptStarted { attempt_id } = &envelope.event else {
        return Ok(());
    };
    if attempt_id
        .conversation_ordinal(&envelope.conversation_id)
        .is_some()
    {
        return Ok(());
    }
    let exists: bool = transaction
        .query_row_cached(
            "SELECT EXISTS(SELECT 1 FROM entries INDEXED BY entries_attempt_seq WHERE conversation_id=rustx_conversation_row() AND attempt_num=rustx_attempt_num(?1) AND wire_sequence IS NOT NULL)
             OR EXISTS(SELECT 1 FROM event_refs WHERE conversation_id=rustx_conversation_row() AND scope_kind=16 AND ref_key=?1)",
            [attempt_id.as_str()],
            |row| row.get(0),
        )
        .map_err(|error| {
            sqlite_error(&error, format!("attempt start uniqueness probe: {error}"))
        })?;
    if exists {
        return Err(StoreError::TerminalViolation(format!(
            "attempt {attempt_id} already entered durable authority; an attempt identity starts exactly once"
        )));
    }
    Ok(())
}

#[must_use]
pub fn runtime_event_dependency_name(event: &RuntimeEvent) -> &'static str {
    match event {
        RuntimeEvent::ToolCallRequested { .. } => "ToolCallRequested",
        RuntimeEvent::ToolExecutionStarted { .. } => "ToolExecutionStarted",
        RuntimeEvent::ToolExecutionProgress { .. } => "ToolExecutionProgress",
        RuntimeEvent::ToolExecutionDeadlineFired { .. } => "ToolExecutionDeadlineFired",
        RuntimeEvent::ToolExecutionCancellationRequested { .. } => {
            "ToolExecutionCancellationRequested"
        }
        RuntimeEvent::ToolExecutionSettlementObserved { .. } => "ToolExecutionSettlementObserved",
        RuntimeEvent::ToolExecutionSettlementControlFailed { .. } => {
            "ToolExecutionSettlementControlFailed"
        }
        RuntimeEvent::ToolExecutionCompleted { .. } => "ToolExecutionCompleted",
        RuntimeEvent::ToolExecutionFailed { .. } => "ToolExecutionFailed",
        RuntimeEvent::ToolMessageCommitted { .. } => "ToolMessageCommitted",
        RuntimeEvent::BackgroundExecutionCommitted { .. } => "background side-effect authorization",
        RuntimeEvent::AgentActivationAdmission { .. } => "Agent activation admission",
        RuntimeEvent::SubagentOwnershipCommitted { .. } => "subagent side-effect authorization",
        _ => unreachable!("dependency name requested for a non-tool event"),
    }
}

const EVENT_SEQUENCE_SQL: &str = "SELECT min(wire_sequence),count(*) FROM (
    SELECT wire_sequence FROM entries INDEXED BY entries_wire
    WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?2
      AND event_id IS NULL
      AND coalesce(wire_conversation_id,rustx_conversation()) || '-event-' || wire_sequence = ?1
    UNION ALL SELECT wire_sequence FROM event_aliases
    WHERE conversation_id=rustx_conversation_row() AND event_id=?1)";

pub fn find_event_sequence(
    connection: &rusqlite::Connection,
    event_id: &str,
) -> Result<Option<u64>, StoreError> {
    if event_id.is_empty() {
        return Ok(None);
    }
    let candidate = event_id
        .rsplit_once("-event-")
        .and_then(|(_, suffix)| suffix.parse::<i64>().ok())
        .filter(|sequence| *sequence > 0)
        .unwrap_or(0);
    let (sequence, matches): (Option<u64>, u8) = connection
        .query_row_cached(EVENT_SEQUENCE_SQL, params![event_id, candidate], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(|error| sqlite_error(&error, format!("event identity probe: {error}")))?;
    if matches > 1 {
        return Err(storage(
            "event identity has conflicting sequence and alias rows",
        ));
    }
    Ok(sequence)
}

pub fn find_event_by_id(
    connection: &rusqlite::Connection,
    event_id: &EventId,
) -> Result<Option<RuntimeEventEnvelope>, StoreError> {
    let Some(sequence) = find_event_sequence(connection, event_id.as_str())? else {
        return Ok(None);
    };
    find_event_at_sequence(connection, sequence)
}

pub fn find_event_json_by_id(
    connection: &rusqlite::Connection,
    event_id: &str,
    lookup: &str,
) -> Result<Option<String>, StoreError> {
    let Some(sequence) = find_event_sequence(connection, event_id)? else {
        return Ok(None);
    };
    let Some(event) = find_event_at_sequence(connection, sequence)? else {
        return Ok(None);
    };
    super::encode(&event, lookup).map(Some)
}

/// Compares a retried event with its durable copy. Event Journal sequence is
/// store-allocated and therefore intentionally excluded; every other field
/// is part of the producer's frozen terminal transition identity.
#[must_use]
pub fn same_event_ignoring_sequence(
    existing: &RuntimeEventEnvelope,
    requested: &RuntimeEventEnvelope,
) -> bool {
    existing.event_id == requested.event_id
        && existing.conversation_id == requested.conversation_id
        && existing.attempt_id == requested.attempt_id
        && existing.turn_id == requested.turn_id
        && existing.timestamp == requested.timestamp
        && existing.event == requested.event
}

pub fn find_event_at_sequence(
    transaction: &rusqlite::Connection,
    sequence: u64,
) -> Result<Option<RuntimeEventEnvelope>, StoreError> {
    let sequence = seq_to_i64(sequence)?;
    let conv_key: String = transaction
        .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
        .map_err(|error| sqlite_error(&error, format!("conversation key: {error}")))?;
    transaction
        .query_row_cached(
            "SELECT wire_sequence,wire_conversation_id,event_id,attempt_num,attempt_id,turn_num,turn_id,event_timestamp,event_json
             FROM entries INDEXED BY entries_wire
             WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?1",
            [sequence],
            |row| Ok(super::event_envelope::decode_row(row, 0, &conv_key)),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, format!("event sequence probe: {error}")))?
        .transpose()
}

/// Loads the User notification a detached terminal fact references: the
/// pending row when it has not been adopted yet, otherwise the canonical
/// Ledger row.
pub fn load_user_notification_tx(
    transaction: &Transaction<'_>,
    message_id: &MessageId,
    domain: &str,
) -> Result<UserMessageBlock, StoreError> {
    let message =
        if let Some(pending) = super::inbox::pending_message(transaction, message_id.as_str())? {
            MessageBlock::User(pending)
        } else {
            load_message_tx(transaction, message_id)?
        };
    let MessageBlock::User(notification) = message else {
        return Err(StoreError::InvalidReference(format!(
            "{domain} terminal fact references non-User notification {message_id}"
        )));
    };
    if notification.id != *message_id {
        return Err(StoreError::InvalidReference(format!(
            "{domain} terminal fact references {message_id}, but the stored notification is {}",
            notification.id
        )));
    }
    Ok(notification)
}

/// Whether an event has a transcript-visible or otherwise compound durable
/// owner that must return through a purpose-specific transition.
#[must_use]
#[cfg(any(test, feature = "test-hooks"))]
fn requires_specialized_transition(event: &RuntimeEvent) -> bool {
    matches!(
        event,
        RuntimeEvent::Goal {
            fact: rustx_transcript::goal::GoalFact::Written { .. }
                | rustx_transcript::goal::GoalFact::RoundAdmitted { .. }
        } | RuntimeEvent::HookStopBoundary { .. }
            | RuntimeEvent::HookRunStarted { .. }
            | RuntimeEvent::HookRunSettled { .. }
            | RuntimeEvent::InboundTurnAdopted { .. }
            | RuntimeEvent::AssistantMessageCommitted { .. }
            | RuntimeEvent::ToolMessageCommitted { .. }
            | RuntimeEvent::CompactionCompleted { .. }
            | RuntimeEvent::ModelRequestStarted { .. }
            | RuntimeEvent::AuxiliaryCallStarted { .. }
            | RuntimeEvent::AuxiliaryCallSettled { .. }
            | RuntimeEvent::AuxiliaryRetryScheduled { .. }
            | RuntimeEvent::ContextContributionEmitted { .. }
            | RuntimeEvent::BackgroundExecutionCommitted { .. }
            | RuntimeEvent::BackgroundTerminalPublished { .. }
            | RuntimeEvent::SubagentTerminalPublished { .. }
            | RuntimeEvent::SubagentTerminalSettled { .. }
            | RuntimeEvent::WorkflowStarted { .. }
            | RuntimeEvent::WorkflowDeliveryCommitted { .. }
            | RuntimeEvent::WorkflowAgentOutputCommitted { .. }
            | RuntimeEvent::InteractionRequested { .. }
            | RuntimeEvent::InteractionSettled { .. }
            | RuntimeEvent::ConfigurationApplied { .. }
    )
}

pub fn validate_canonical_event_for_message(
    message: &MessageBlock,
    event: &RuntimeEvent,
) -> Result<(), StoreError> {
    let message_id = crate::working_set::message_id_of(message);
    match (message, event) {
        (
            MessageBlock::Assistant(assistant),
            RuntimeEvent::AssistantMessageCommitted {
                aborted,
                message_id: event_id,
            },
        ) if event_id == &message_id && *aborted == assistant.aborted => Ok(()),
        (
            MessageBlock::Tool(tool),
            RuntimeEvent::ToolMessageCommitted {
                message_id: event_id,
                tool_call_id,
            },
        ) if event_id == &message_id && tool_call_id == &tool.tool_call_id => Ok(()),
        _ => Err(StoreError::InvalidReference(format!(
            "canonical event does not identify the exact committed message {message_id}"
        ))),
    }
}

#[allow(clippy::too_many_lines)]
pub(super) fn turn_number(turn: &TurnId) -> Option<i64> {
    let text = turn.as_str();
    if !matches!(text.as_bytes().first(), Some(b'1'..=b'9')) {
        return None;
    }
    text.parse().ok()
}

fn task_scopes(event: &RuntimeEvent) -> Option<Vec<(String, bool)>> {
    if let RuntimeEvent::BackgroundExecutionCommitted { execution_id, .. } = event {
        return Some(vec![(format!("background:{execution_id}"), false)]);
    }
    if let RuntimeEvent::BackgroundTerminalPublished { execution_id, .. } = event {
        return Some(vec![(format!("background:{execution_id}"), true)]);
    }
    if let RuntimeEvent::AgentActivationAdmission {
        activation_id,
        phase,
        ..
    } = event
    {
        return Some(vec![(
            format!("agent-admission:{activation_id}"),
            matches!(
                phase,
                rustx_events::types::AgentActivationAdmissionPhase::RolledBack {
                    physical_settlement_proven: true
                }
            ),
        )]);
    }
    if let RuntimeEvent::SubagentOwnershipCommitted {
        subagent_id,
        admitted_authority,
        ownership,
        ..
    } = event
    {
        let mut keys = vec![(format!("subagent:{subagent_id}"), false)];
        if admitted_authority.is_none()
            && *ownership == rustx_events::types::SubagentOwnershipKind::Normal
        {
            keys.push((format!("agent-admission:{subagent_id}"), true));
        }
        return Some(keys);
    }
    if let RuntimeEvent::SubagentTerminalPublished { subagent_id, .. } = event {
        return Some(vec![(format!("subagent:{subagent_id}"), true)]);
    }
    if let RuntimeEvent::SubagentTerminalSettled { subagent_id, .. } = event {
        return Some(vec![(format!("subagent:{subagent_id}"), true)]);
    }
    if let RuntimeEvent::InteractionRequested {
        interaction_id,
        subject,
    } = event
    {
        let mut keys = vec![(format!("interaction:{interaction_id}"), false)];
        if let InteractionSubject::Approval {
            invocation_id:
                id @ (rustx_transcript::tools::types::ToolInvocationId::Workflow { .. }
                | rustx_transcript::tools::types::ToolInvocationId::Programmatic { .. }),
            ..
        } = subject
        {
            keys.push((native_approval_key(id), true));
        }
        return Some(keys);
    }
    if let RuntimeEvent::InteractionSettled { interaction_id, .. } = event {
        return Some(vec![(format!("interaction:{interaction_id}"), true)]);
    }
    None
}

fn scopes(
    tail: &JournalTail,
    event: &RuntimeEventEnvelope,
) -> Result<Vec<(String, bool)>, StoreError> {
    match &event.event {
        RuntimeEvent::AttemptStarted { .. } | RuntimeEvent::HookStopBoundary { .. } => {
            return Ok(Vec::new());
        }
        RuntimeEvent::HookRunStarted { run, .. } => {
            return Ok(vec![(format!("hook-run:{}", run.run_id), false)]);
        }
        RuntimeEvent::HookRunSettled { run, .. } => {
            return Ok(vec![(format!("hook-run:{}", run.run_id), true)]);
        }
        RuntimeEvent::AuxiliaryCallStarted { call_id, .. } => {
            return Ok(vec![(format!("auxiliary-call:{call_id}"), false)]);
        }
        RuntimeEvent::AuxiliaryCallSettled { call_id, .. } => {
            return Ok(vec![(format!("auxiliary-call:{call_id}"), true)]);
        }
        RuntimeEvent::ModelRequestStarted {
            owner: ModelRequestOwner::Auxiliary { call_id, ordinal },
            request_id,
            ..
        } => {
            return Ok(vec![
                (format!("auxiliary-call:{call_id}:request:{ordinal}"), false),
                (format!("auxiliary-request:{request_id}"), false),
            ]);
        }
        RuntimeEvent::ModelRequestCompleted {
            owner: ModelRequestOwner::Auxiliary { call_id, ordinal },
            request_id,
            ..
        }
        | RuntimeEvent::ModelRequestFailed {
            owner: ModelRequestOwner::Auxiliary { call_id, ordinal },
            request_id,
            ..
        } => {
            return Ok(vec![
                (format!("auxiliary-call:{call_id}:request:{ordinal}"), true),
                (format!("auxiliary-request:{request_id}"), true),
            ]);
        }
        RuntimeEvent::CompactionStarted { operation_id, .. } => {
            return Ok(vec![(format!("compaction:{operation_id}"), false)]);
        }
        RuntimeEvent::CompactionCompleted { operation_id, .. }
        | RuntimeEvent::CompactionSkipped { operation_id }
        | RuntimeEvent::CompactionCancelled { operation_id }
        | RuntimeEvent::CompactionFailed { operation_id, .. } => {
            return Ok(vec![(format!("compaction:{operation_id}"), true)]);
        }
        _ => {}
    }
    if let Some(keys) = task_scopes(&event.event) {
        return Ok(keys);
    }
    let attempt = event.attempt_id.as_ref().or(match &event.event {
        RuntimeEvent::AttemptStarted { attempt_id }
        | RuntimeEvent::AttemptCompleted { attempt_id, .. }
        | RuntimeEvent::AttemptCancelled { attempt_id, .. }
        | RuntimeEvent::AttemptTimedOut { attempt_id }
        | RuntimeEvent::AttemptLimitExceeded { attempt_id, .. }
        | RuntimeEvent::AttemptFailed { attempt_id, .. } => Some(attempt_id),
        _ => None,
    });
    let mut keys = Vec::new();
    let terminal = is_terminal(&event.event);
    let active = attempt.is_some() && attempt == tail.active.as_ref();
    if let Some(owner) = attempt
        && (!active || terminal)
    {
        keys.push((format!("attempt:{owner}"), terminal));
    }
    if !terminal && let Some(turn) = event.turn_id.as_ref() {
        let closing = matches!(event.event, RuntimeEvent::TurnCompleted);
        if active && let Some(number) = turn_number(turn) {
            if number <= tail.closed_turn {
                return Err(StoreError::TerminalViolation(format!(
                    "turn {turn} is already terminal"
                )));
            }
            if !closing {
                return Ok(keys);
            }
        }
        let owner = event
            .attempt_id
            .as_ref()
            .map_or_else(|| event.conversation_id.as_str(), AttemptId::as_str);
        keys.push((format!("turn:{owner}:{turn}"), closing));
    }
    Ok(keys)
}

fn has_related_terminal(key: &str) -> bool {
    key.starts_with("auxiliary-request:")
        || key.starts_with("agent-admission:")
        || key.starts_with("native-approval:")
}

pub(super) fn terminal_sequence(
    connection: &rusqlite::Connection,
    key: &str,
) -> Result<Option<u64>, StoreError> {
    let terminal = |sql| {
        connection
            .query_row_cached(sql, [key], |row| row.get(0))
            .optional()
            .map_err(|error| sqlite_error(&error, format!("seek lifecycle terminal: {error}")))
    };
    if has_related_terminal(key) {
        let related = terminal(
            "SELECT wire_sequence FROM lifecycle_terminals INDEXED BY lifecycle_terminals_related WHERE conversation_id=rustx_conversation_row() AND related_key=?1 LIMIT 1",
        )?;
        if related.is_some() {
            return Ok(related);
        }
    }
    terminal(
        "SELECT wire_sequence FROM lifecycle_terminals WHERE conversation_id=rustx_conversation_row() AND terminal_key=?1 LIMIT 1",
    )
}

fn close_scopes(
    db: &Transaction<'_>,
    tail: &JournalTail,
    event: &RuntimeEventEnvelope,
) -> Result<[Option<String>; 2], StoreError> {
    if let RuntimeEvent::CompactionOperationUpdated { status } = &event.event
        && status.phase.is_terminal()
        && status.phase != rustx_events::context::operation::CompactionOperationPhase::Committed
    {
        return Ok([Some(format!("compaction:{}", status.operation_id)), None]);
    }
    let mut terminals = [None, None];
    let mut slots = terminals.iter_mut();
    for (key, closing) in scopes(tail, event)? {
        if (!closing || has_related_terminal(&key)) && terminal_sequence(db, &key)?.is_some() {
            return Err(StoreError::TerminalViolation(format!(
                "lifecycle {key} is already terminal"
            )));
        }
        if closing {
            *slots
                .next()
                .expect("an entry closes at most two independent scopes") = Some(key);
        }
    }
    Ok(terminals)
}

pub(super) fn turn_is_complete(
    transaction: &Transaction<'_>,
    attempt: &AttemptId,
    turn: &TurnId,
) -> Result<bool, StoreError> {
    Ok(terminal_sequence(transaction, &format!("turn:{attempt}:{turn}"))?.is_some())
}

#[must_use]
pub fn is_terminal(event: &RuntimeEvent) -> bool {
    matches!(
        event,
        RuntimeEvent::AttemptCompleted { .. }
            | RuntimeEvent::AttemptCancelled { .. }
            | RuntimeEvent::AttemptTimedOut { .. }
            | RuntimeEvent::AttemptLimitExceeded { .. }
            | RuntimeEvent::AttemptFailed { .. }
            | RuntimeEvent::BackgroundTerminalPublished { .. }
            | RuntimeEvent::SubagentTerminalPublished { .. }
            | RuntimeEvent::SubagentTerminalSettled { .. }
            | RuntimeEvent::InteractionSettled { .. }
    )
}

const AGENT_CATALOG_KIND: &str = "agent_mcp_catalog";

impl Session {
    /// The first successful discovery belongs to this Agent's Conversation.
    pub fn agent_catalog(&self, source: &str) -> Result<Option<String>, StoreError> {
        let connection = self.lock()?;
        crate::records::documents::read_document(
            &connection,
            self.conversation_id.as_str(),
            AGENT_CATALOG_KIND,
            source,
        )
        .map(|document| document.map(|value| value.content))
    }

    /// A new Activation may reuse a catalog but cannot replace it.
    pub fn bind_agent_catalog(&self, source: String, catalog: String) -> Result<(), StoreError> {
        let conversation = self.conversation_id.clone();
        self.write_batch(move |transaction| {
            crate::records::documents::create_document_base(
                transaction,
                conversation.as_str(),
                AGENT_CATALOG_KIND,
                &source,
                None,
                &catalog,
            )?;
            Ok(())
        })
    }
}
impl crate::SessionReader {
    /// Bound a management traversal while unrelated execution may append events.
    pub fn event_high_watermark(&self) -> Result<u64, StoreError> {
        self.lock()?
            .query_row(
                "SELECT coalesce(max(wire_sequence),0) FROM conversation_entries WHERE wire_sequence IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .map_err(|e| storage(format!("event high watermark: {e}")))
    }
}
impl Session {
    pub(super) fn ownership_transition(
        &self,
        event: &RuntimeEvent,
    ) -> Result<Option<Box<dyn std::any::Any + Send>>, StoreError> {
        if matches!(
            event,
            RuntimeEvent::AgentActivationAdmission { .. }
                | RuntimeEvent::SubagentOwnershipCommitted { .. }
                | RuntimeEvent::SubagentTerminalPublished { .. }
                | RuntimeEvent::SubagentPhysicalSettlementProven { .. }
                | RuntimeEvent::SubagentTerminalSettled { .. }
        ) {
            self.lifecycle
                .as_ref()
                .map(|access| {
                    access
                        .ownership_mutation()
                        .map_err(|e| storage(e.to_string()))
                })
                .transpose()
        } else {
            Ok(None)
        }
    }
    pub(crate) fn commit_fact(
        &self,
        event: RuntimeEventEnvelope,
        authority: Option<&crate::journal::PrivateAgentAuthority>,
    ) -> Result<RuntimeEventEnvelope, StoreError> {
        let _ownership = self.ownership_transition(&event.event)?;
        let authority = authority.cloned();
        let owner = self.clone();
        let (event, appended) = self.write_batch(move |transaction| {
            if matches!(
                event.event,
                RuntimeEvent::SubagentPhysicalSettlementProven { .. }
                    | RuntimeEvent::AgentActivationAdmission {
                        phase: rustx_events::types::AgentActivationAdmissionPhase::RolledBack {
                            physical_settlement_proven: true
                        },
                        ..
                    }
            ) && let Some(existing) = find_event_by_id(transaction, &event.event_id)?
            {
                let mut retry = event;
                retry.timestamp = existing.timestamp;
                if !same_event_ignoring_sequence(&existing, &retry) {
                    return Err(StoreError::InvalidReference(
                        "physical settlement proof retry conflicts with its committed identity"
                            .into(),
                    ));
                }
                return Ok((existing, false));
            }
            #[cfg(any(test, feature = "test-hooks"))]
            if matches!(
                &event.event,
                RuntimeEvent::AttemptCompleted { .. }
                    | RuntimeEvent::AttemptCancelled { .. }
                    | RuntimeEvent::AttemptTimedOut { .. }
                    | RuntimeEvent::AttemptLimitExceeded { .. }
                    | RuntimeEvent::AttemptFailed { .. }
            ) {
                owner.terminal_event_attempts.fetch_add(1, Ordering::SeqCst);
                if Self::consume(&owner.fail_terminal_event_remaining) {
                    return Err(storage("fault injected: terminal event commit"));
                }
            }
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&owner.fail_event_remaining) {
                return Err(storage("fault injected: event commit"));
            }
            persist_agent_authority_tx(
                transaction,
                &owner.conversation_id,
                &event.event,
                authority.as_ref(),
            )?;
            process_death::reach_event("before:event", &event.event);
            let persisted =
                persist_event_tx(&owner.conn, transaction, &owner.conversation_id, event)?;
            Ok((persisted.event, true))
        })?;
        if appended {
            process_death::reach_event("after:event", &event.event);
        }
        Ok(event)
    }
}

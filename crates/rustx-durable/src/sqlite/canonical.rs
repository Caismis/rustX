//! The canonical Message Ledger, Surface, and transcript domain.

use crate::sqlite::statements::FixedStatements;
use rustx_types::events::types::EphemeralObservation;
#[cfg(test)]
mod tests;

use rusqlite::OptionalExtension;
use sha2::Digest;
pub mod ledger;
pub(super) mod tools;
pub mod transcript;

#[cfg(any(test, feature = "test-hooks"))]
use self::ledger::load_head;
use self::ledger::{
    ensure_surface_head, load_message, load_surface_history, load_transcript_reference,
    reconstruct_surface, update_surface_head,
};
use self::transcript::{
    inherited_transcript_through, load_canonical_rows, load_transcript_item, load_transcript_page,
    load_transcript_tools, load_user_message_boundaries, load_user_message_boundaries_page,
};
use super::journal::{
    CanonicalCommit, persist_canonical_event_tx, persist_event_tx,
    validate_canonical_event_for_message,
};
use super::{
    SqliteConversationStore, append_validation, content, decode, encode, journal_prefix,
    nonnegative, observation, observation_receipt, observation_state, observation_tools,
    observation_turn, optional_display_layout, projection, provenance, reading, seq_to_i64,
    storage,
};
use crate::process_death;
use crate::{
    CanonicalMessagePage, CanonicalStore, ConversationStoreError, DurableConversationHead,
    LineageSeed, SurfaceUserMessageBoundary, SurfaceUserMessageBoundaryPage,
    TRANSCRIPT_BOOTSTRAP_PAGE_LIMIT, TranscriptCommitReceipt, TranscriptCursor, TranscriptEntry,
    TranscriptItem, TranscriptPage,
};
use chrono::Utc;
#[cfg(any(test, feature = "test-hooks"))]
use rusqlite::TransactionBehavior;
use rusqlite::{Connection, params};
use rustx_conversation::{SurfaceOp, SurfaceRevision};
use rustx_types::events::types::RuntimeEventEnvelope;
#[cfg(any(test, feature = "test-hooks"))]
use rustx_types::message::types::AssistantContentBlock;
use rustx_types::message::types::MessageBlock;
use rustx_types::observation::content::CanonicalContentLocator;
use rustx_types::runtime::identity::{ConversationId, EventId, MessageId, ToolCallId};
use sha2::Sha256;
use std::collections::BTreeSet;
use std::sync::Arc;
#[cfg(any(test, feature = "test-hooks"))]
use std::sync::atomic::Ordering;

pub mod first_human;

/// Position of a committed human prompt, including prompts retired by compaction.
pub struct OrdinaryHumanBoundary {
    pub message_id: MessageId,
    pub position: u64,
    pub surface_revision: SurfaceRevision,
}

/// Resolves the exact canonical result's committing Assistant/Attempt from
/// primary canonical and Journal evidence, validating the native result.
pub fn tool_result_owner(
    connection: &Connection,
    message: &MessageId,
    call: &rustx_types::runtime::identity::ToolCallId,
    through: u64,
) -> Result<Option<crate::store::canonical::CanonicalToolResultOwner>, ConversationStoreError> {
    let body = load_message(connection, message)?;
    let MessageBlock::Tool(result) = body else {
        return Err(storage("missing native ToolResult ownership"));
    };
    if result.tool_call_id != *call {
        return Err(storage("native ToolResult correlation differs"));
    }
    let assistant_message_id = &result.occurrence.assistant_message_id;
    let owner = load_message(connection, assistant_message_id)?;
    let MessageBlock::Assistant(owner) = owner else {
        return Err(storage("canonical Tool owner is not an Assistant"));
    };
    let (_, proposal) = tools::call_at(&owner, result.occurrence.block_index)?;
    if proposal.id != result.tool_call_id || proposal.tool_id != result.tool_id {
        return Err(storage("native ToolResult correlation or owner differs"));
    }
    let Some(event) = tools::assistant_commit(connection, assistant_message_id)? else {
        return Ok(None);
    };
    if event.sequence > through {
        return Err(ConversationStoreError::InvalidReference(
            "native Assistant commit is after the recovery fact".into(),
        ));
    }
    Ok(event.attempt_id.map(
        |attempt_id| crate::store::canonical::CanonicalToolResultOwner {
            assistant_message_id: assistant_message_id.clone(),
            attempt_id,
        },
    ))
}

pub fn assistant_owner(
    connection: &Connection,
    assistant: &MessageId,
) -> Result<Option<rustx_types::runtime::identity::AttemptId>, ConversationStoreError> {
    let message = load_message(connection, assistant)?;
    if matches!(message, MessageBlock::Assistant(ref owner) if tools::calls(owner).next().is_some())
    {
        return Ok(
            tools::assistant_commit(connection, assistant)?.and_then(|event| event.attempt_id)
        );
    }
    Ok(None)
}

const CODE_MODE_STORE_HEAD: &str = "SELECT id, record->'$.code_mode_store' FROM ledger_entries
    WHERE message_ordinal IS NOT NULL AND json_type(record,'$.code_mode_store') IS NOT NULL
    ORDER BY message_ordinal DESC LIMIT 1";

fn validate_store_commit(
    transaction: &Connection,
    messages: &[MessageBlock],
    update: &crate::CodeModeStoreCommit,
) -> Result<(), ConversationStoreError> {
    let current: Option<u64> = transaction
        .query_row_cached(CODE_MODE_STORE_HEAD, [], |row| row.get(0))
        .optional()
        .map_err(|error| super::sqlite_error(&error, "read Code Mode store head"))?;
    if current != update.snapshot.position {
        return Err(storage(
            "Code Mode store changed during canonical settlement",
        ));
    }
    if !messages
        .iter()
        .any(|message| crate::store::canonical::store_owner(message) == Some(&update.owner))
    {
        return Err(ConversationStoreError::InvalidReference(
            "Code Mode store requires its successful canonical Tool result".into(),
        ));
    }
    Ok(())
}

impl SqliteConversationStore {
    /// Initialize or verify a session against its committed prefix.
    ///
    /// # Errors
    /// Returns the storage or integrity error before recovery can activate the session.
    pub fn initialize_session(&self) -> Result<(), ConversationStoreError> {
        self.initialize_from(None)
    }

    fn initialize_from(
        &self,
        supplied: Option<&[MessageBlock]>,
    ) -> Result<(), ConversationStoreError> {
        let fresh = self.read_transaction(|tx| {
            if super::forks::is_fork(tx)? {
                validate_fork_bootstrap(tx, supplied)?;
                return Ok(None);
            }
            let Some(bootstrap) = read_seed(tx)? else {
                let seed = LineageSeed::history(supplied.unwrap_or_default().to_vec());
                return load_seed_provenance(tx, seed).map(Some);
            };
            let count = bootstrap.messages;
            let revision = SurfaceRevision::new(count);
            let seed = if let Some(messages) = supplied {
                let history = load_surface_history(tx, revision)?;
                if count != messages.len() as u64
                    || bootstrap.history_digest != initial_history_digest(messages)?
                {
                    return Err(ConversationStoreError::InitialHistoryMismatch);
                }
                LineageSeed::replayed(messages.to_vec(), history)?
            } else {
                ledger::validate_surface_revision(tx, revision)?;
                let messages = transcript::load_canonical_through(tx, seq_to_i64(count)?)?;
                if bootstrap.history_digest != initial_history_digest(&messages)? {
                    return Err(ConversationStoreError::InitialHistoryMismatch);
                }
                LineageSeed::history(messages)
            };
            let seed = seed
                .with_inbound_receipts(&super::lineage::inbound_receipts(tx, count)?)?
                .with_child_reports(&super::lineage::child_reports(tx, count)?)?
                .with_adopted_batches(super::lineage::inherited_adopted_batches(tx)?)?
                .with_addresses(&super::lineage::inherited_addresses(
                    tx,
                    &self.conversation_id,
                )?);
            let seed = load_seed_provenance(tx, seed)?;
            let occupancy = crate::context_resources::inherit(
                seed.turns(),
                seed.canonical(),
                seed.projections(),
            );
            verify_occupancy(&bootstrap)?;
            if bootstrap.occupancy.get() != encode(&occupancy, "bootstrap occupancy")? {
                return Err(ConversationStoreError::InitialHistoryMismatch);
            }
            provenance::verify_seed_membership(tx, &seed)?;
            Ok(None)
        })?;
        if let Some(seed) = fresh {
            self.initialize_lineage(&seed)?;
        }
        Ok(())
    }
}

fn load_seed_provenance(
    connection: &Connection,
    seed: LineageSeed,
) -> Result<LineageSeed, ConversationStoreError> {
    let mut inherited = crate::projection::LineageProjections::default();
    let mut after = rustx_types::context::checkpoint::ProjectionActivationId(0);
    loop {
        let page = projection::timeline(connection, after, 64)?;
        let Some(last) = page.last() else { break };
        after = last.activation.activation;
        for record in page {
            if record.activation.destination_installation.is_some() {
                inherited.push(&projection::load_checkpoint(connection, record.activation)?)?;
            }
        }
    }
    seed.with_projections(inherited)?
        .with_completed_responses(provenance::responses(connection)?)?
        .with_turns(provenance::turns(connection)?)
}

fn validate_fork_bootstrap(
    connection: &Connection,
    supplied: Option<&[MessageBlock]>,
) -> Result<(), ConversationStoreError> {
    const SEED: &str =
        "SELECT message_id, CASE WHEN context=2 THEN message_json ELSE resolved_message_json END,
                CASE WHEN surface_revision=message_ordinal THEN message_ordinal END
         FROM temp.fork_messages WHERE message_ordinal<=?1 ORDER BY message_ordinal";
    const TAIL: &str =
        "SELECT message_id, CASE WHEN context=2 THEN message_json ELSE resolved_message_json END,
                CASE WHEN surface_revision=message_ordinal THEN message_ordinal END
         FROM temp.fork_messages WHERE ?1=0 OR message_ordinal>?1";
    let (count, seed_len, digest): (usize, usize, Option<String>) = connection.query_row_cached(
        "SELECT child.record->>'$.parent_ledger', CASE WHEN EXISTS (
             SELECT 1 FROM main.entries WHERE conversation_id=root.id AND id<=chain.through
             AND message_ordinal=root.record->>'$.seed.messages'
         ) THEN root.record->>'$.seed.messages' ELSE 0 END, root.record->>'$.seed.history_digest'
         FROM conversations child, temp.fork_chain chain JOIN main.conversations root ON root.id=chain.id
         WHERE child.id=rustx_conversation_row() AND child.record->>'$.initialized'=1
            AND json_type(child.record,'$.seed')='object' AND root.parent_id IS NULL",
        [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).map_err(|error| super::sqlite_error(&error, "read fork bootstrap boundary"))?;
    if supplied.is_some_and(|messages| messages.len() != count) {
        return Err(ConversationStoreError::InitialHistoryMismatch);
    }
    ledger::validate_surface_revision(connection, SurfaceRevision::new(count as u64))?;
    let mut seen = 0;
    for (seed, sql) in [(true, SEED), (false, TAIL)] {
        if seed && seed_len == 0 {
            continue;
        }
        let mut hash = Sha256::new_with_prefix(BOOTSTRAP_DOMAIN);
        let mut statement = connection
            .prepare_cached(sql)
            .map_err(|error| super::sqlite_error(&error, "prepare fork bootstrap"))?;
        let mut rows = statement
            .query([seed_len])
            .map_err(|error| super::sqlite_error(&error, "read fork bootstrap"))?;
        while let Some(row) = rows
            .next()
            .map_err(|error| super::sqlite_error(&error, "read fork bootstrap row"))?
        {
            let (ordinal, message) = transcript::canonical_message(row)?;
            if !(1..=count).contains(&ordinal) || (seed && ordinal != seen + 1) {
                return Err(ConversationStoreError::InitialHistoryMismatch);
            }
            if seed {
                hash_seed_message(&mut hash, &message)?;
            }
            if let Some(messages) = supplied {
                let reset = crate::lineage_remap::reset_directory(&message);
                if &messages[ordinal - 1] != reset.as_ref().unwrap_or(&message) {
                    return Err(ConversationStoreError::InitialHistoryMismatch);
                }
            }
            seen += 1;
        }
        if seed
            && (seen != seed_len
                || digest.as_deref() != Some(format!("{:x}", hash.finalize()).as_str()))
        {
            return Err(ConversationStoreError::InitialHistoryMismatch);
        }
    }
    if seen != count {
        return Err(ConversationStoreError::InitialHistoryMismatch);
    }
    Ok(())
}

impl CanonicalStore for SqliteConversationStore {
    fn code_mode_store(&self) -> Result<crate::CodeModeStore, ConversationStoreError> {
        let connection = self.lock()?;
        let head: Option<(u64, String)> = connection
            .query_row_cached(CODE_MODE_STORE_HEAD, [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
            .map_err(|error| super::sqlite_error(&error, "load Code Mode store"))?;
        let Some((position, json)) = head else {
            return Ok(crate::CodeModeStore::default());
        };
        Ok(crate::CodeModeStore {
            position: Some(position),
            values: decode(&json, "Code Mode store")?,
        })
    }

    fn recovery_tool_result_owner(
        &self,
        message: &MessageId,
        call: &rustx_types::runtime::identity::ToolCallId,
        through: u64,
    ) -> Result<Option<crate::store::canonical::CanonicalToolResultOwner>, ConversationStoreError>
    {
        let connection = self.lock()?;
        tool_result_owner(&connection, message, call, through)
    }

    fn latest_human_activity(
        &self,
    ) -> Result<Option<chrono::DateTime<chrono::Utc>>, ConversationStoreError> {
        let connection = self.lock()?;
        let activity: Option<(i64, u32)> = connection
            .query_row_cached(HUMAN_ACTIVITY_SQL, [i64::MAX], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        activity
            .map(|(seconds, nanos)| {
                chrono::DateTime::from_timestamp(seconds, nanos)
                    .ok_or_else(|| storage("native human activity timestamp unavailable"))
            })
            .transpose()
    }

    fn latest_todo_publication(&self) -> Result<Option<MessageBlock>, ConversationStoreError> {
        let connection = self.lock()?;
        let row: Option<(String, String)> = connection
            .query_row_cached(
                "SELECT message_id,resolved_message_json FROM canonical_messages WHERE todo_publication=1 ORDER BY message_ordinal DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        row.map(|(stored_id, json)| {
            let message: MessageBlock = crate::sqlite::decode(&json, "Ledger message")?;
            if rustx_conversation::message_id_of(&message).as_str() != stored_id
                || !rustx_types::tools::todo::is_publication(&message)
            {
                return Err(ConversationStoreError::InvalidReference(format!(
                    "Ledger row {stored_id} is not its indexed todo result"
                )));
            }
            Ok(message)
        })
        .transpose()
    }

    fn canonical_assistant_owner(
        &self,
        assistant: &MessageId,
    ) -> Result<Option<rustx_types::runtime::identity::AttemptId>, ConversationStoreError> {
        let connection = self.lock()?;
        assistant_owner(&connection, assistant)
    }

    fn canonical_bodies(&self) -> Arc<rustx_conversation::bodies::CanonicalBodies> {
        Arc::clone(&self.conn.history_cache.bodies)
    }

    fn first_human_source(
        &self,
    ) -> Result<Option<crate::store::canonical::FirstHumanSource>, ConversationStoreError> {
        let connection = self.lock()?;
        first_human::read(&connection, &self.conversation_id)
    }

    fn transcript_tool_headers(
        &self,
        cut: &crate::observation::ObservationReadCut,
        locator: &rustx_types::observation::content::CanonicalContentLocator,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::NativeToolObservationPage, ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let result = observation_tools::page(
            &transaction,
            &self.conversation_id,
            cut,
            locator,
            offset,
            limit,
        )?;
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(result)
    }

    fn code_mode_children(
        &self,
        cut: &crate::observation::ObservationReadCut,
        locator: &rustx_types::observation::content::CanonicalContentLocator,
        block: rustx_types::message::types::ContentBlockIndex,
        window: std::ops::Range<usize>,
    ) -> Result<crate::observation::code_mode::CodeModeObservation, ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        observation_tools::programmatic_page(
            &transaction,
            &self.conversation_id,
            cut,
            locator,
            block,
            window,
        )
    }

    fn is_initialized(&self) -> Result<bool, ConversationStoreError> {
        let connection = self.lock()?;
        let (initialized, identity): (i64, Option<i64>) = connection
            .prepare_cached("SELECT (record->>'$.initialized'), CASE WHEN json_type(record,'$.seed') IS NOT NULL THEN 1 END FROM conversations WHERE rowid=rustx_conversation_row()")
            .map_err(|error| crate::sqlite::sqlite_error(&error,format!("bootstrap state: {error}")))?
            .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(|error| crate::sqlite::sqlite_error(&error,format!("bootstrap state: {error}")))?;
        match (initialized, identity) {
            (0, None) => Ok(false),
            (1, Some(1)) => Ok(true),
            _ => Err(storage(
                "missing or inconsistent immutable bootstrap identity",
            )),
        }
    }
    fn initialize(&self, messages: &[MessageBlock]) -> Result<(), ConversationStoreError> {
        self.initialize_from(Some(messages))
    }
    #[allow(clippy::too_many_lines)]
    fn initialize_lineage(&self, seed: &LineageSeed) -> Result<(), ConversationStoreError> {
        let validated =
            LineageSeed::replayed(seed.canonical().to_vec(), seed.surface_history().to_vec())?
                .with_completed_responses(seed.completed_responses().to_vec())?
                .with_turns(seed.turns().to_vec())?
                .with_adopted_batches(seed.adopted_batches().to_vec())?
                .with_projections(seed.projections().clone())?
                .with_addresses(seed.addresses())
                .with_inbound_receipts(seed.inbound_receipts())?
                .with_child_reports(seed.child_reports())?
                .with_code_mode_history(seed.code_mode_history())?
                .with_raw_tool_arguments(seed.raw_tool_arguments().to_vec())?;
        let seed = &validated;
        let messages = seed.canonical();
        let occupancy =
            crate::context_resources::inherit(seed.turns(), seed.canonical(), seed.projections());
        let occupancy_json = encode(&occupancy, "bootstrap occupancy")?;
        let history_digest = initial_history_digest(messages)?;
        let occupancy_digest =
            inherited_occupancy_digest(messages.len() as u64, &history_digest, &occupancy_json);
        let store = self.clone();
        self.write_batch(move |transaction| {
            let seed = &validated;
            let messages = seed.canonical();
            if let Some(bootstrap) = read_seed(transaction)? {
                verify_occupancy(&bootstrap)?;
                let count = bootstrap.messages;
                let bootstrap_revision = SurfaceRevision::new(count);
                projection::verify_lineage(transaction, seed.projections())?;
                if load_surface_history(transaction, bootstrap_revision)? != seed.surface_history()
                {
                    return Err(ConversationStoreError::InitialHistoryMismatch);
                }
                if bootstrap.occupancy.get() != occupancy_json
                    || bootstrap.occupancy_digest != occupancy_digest
                    || count != messages.len() as u64
                    || bootstrap.history_digest != history_digest
                    || provenance::responses(transaction)? != seed.completed_responses()
                    || provenance::turns(transaction)? != seed.turns()
                    || super::lineage::inherited_addresses(transaction, &store.conversation_id)? != *seed.addresses()
                    || super::lineage::inbound_receipts(transaction, count)? != *seed.inbound_receipts()
                    || super::lineage::child_reports(transaction, count)? != *seed.child_reports()
                    || super::lineage::inherited_adopted_batches(transaction)?
                        != seed.adopted_batches()
                {
                    return Err(ConversationStoreError::InitialHistoryMismatch);
                }
                provenance::verify_seed_membership(transaction, seed)?;
            } else {
                let existing: i64 = transaction
                    .query_row(
                        "SELECT COUNT(message_ordinal) FROM conversation_entries",
                        [],
                        |row| row.get(0),
                    )
                    .map_err(|error| {
                        crate::sqlite::sqlite_error(&error, format!("bootstrap ledger probe: {error}"))
                    })?;
                if existing != 0 {
                    return Err(storage(
                        "canonical Ledger exists without bootstrap identity",
                    ));
                }
                let seed_start: u64 = transaction
                    .query_row(
                        "SELECT coalesce(max(position),0) FROM conversation_entries",
                        [],
                        |row| row.get(0),
                    )
                    .map_err(|error| crate::sqlite::sqlite_error(&error, "read seed entry boundary"))?;
                ensure_surface_head(transaction)?;
                if let Some(job) = seed.addresses().last_job {
                    super::jobs::reserve_through(transaction, job)?;
                }
                if seed.addresses() != &crate::reading::InheritedAddresses::default() {
                    crate::records::documents::create_document_base(
                        transaction, store.conversation_id.as_str(), "inherited_addresses", "root", None,
                        &encode(seed.addresses(), "inherited addresses")?,
                    )?;
                }
                let revision = ledger::seed_copy::copy(transaction, &store.conversation_id, seed)?;
                for item in seed.raw_tool_arguments() {
                    content::store_raw_arguments(transaction, item)?;
                    let message = messages
                        .iter()
                        .find(|message| message.id() == &item.message_id)
                        .ok_or_else(|| storage("raw Tool canonical source missing"))?;
                    let position: u64 = transaction
                        .query_row_cached(
                            "SELECT message_ordinal FROM conversation_entries WHERE message_id=?1",
                            [item.message_id.as_str()],
                            |row| row.get(0),
                        )
                        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
                    let _ = optional_display_layout(transaction, || {
                        observation::index::index_message(transaction, message, Some(position))
                    })?;
                }
                if revision != SurfaceRevision::INITIAL {
                    update_surface_head(transaction, revision, 0, None)?;
                }
                transaction
                    .execute(
                        "UPDATE conversations SET record=json_patch(json_object('seed',json_object(
                            'messages',?1,'history_digest',?2,'turns',?3,'responses',?4,
                            'occupancy_json',json(?5),'occupancy_digest',?6,'provenance_digest',?7,
                            'transcript',coalesce((SELECT max(position) FROM visible_transcript),0),
                            'projection_count',0,'projection_digest','')),record) WHERE rowid=rustx_conversation_row()",
                        params![
                            i64::try_from(messages.len())
                                .map_err(|_| storage("initial message count is not representable"))?,
                            history_digest,
                            seq_to_i64(seed.turns().len() as u64)?,
                            seq_to_i64(seed.completed_responses().len() as u64)?,
                            occupancy_json,
                            occupancy_digest,
                            provenance::counts_digest(
                                &history_digest,
                                seq_to_i64(seed.turns().len() as u64)?,
                                seq_to_i64(seed.completed_responses().len() as u64)?
                            )
                        ],
                    )
                    .map_err(|error| {
                        crate::sqlite::sqlite_error(
                            &error,
                            format!("insert bootstrap identity: {error}"),
                        )
                    })?;
                provenance::persist(transaction, seed)?;

                projection::install_lineage(transaction, &store.conversation_id, seed.projections())?;
                let empty_seed = messages.is_empty()
                    && seed.turns().is_empty()
                    && seed.completed_responses().is_empty()
                    && seed.projections().is_empty();
                transaction
                    .execute(
                        "UPDATE conversations SET record=json_set(record,'$.initialized',1,'$.seed',json(CASE WHEN ?1 THEN ?2 ELSE json_set(record->'$.seed',
                            '$.entry_start',?3,'$.entry_end',(SELECT coalesce(max(position),0) FROM conversation_entries),'$.wire',record->>'$.event_seq') END),
                            '$.transcript',coalesce((SELECT max(position) FROM visible_transcript),0),'$.transcript_count',coalesce((SELECT transcript_rank FROM visible_transcript ORDER BY position DESC LIMIT 1),0)) WHERE rowid=rustx_conversation_row()",
                        params![empty_seed, EMPTY_SEED, seed_start],
                    )
                    .map_err(|error| {
                        crate::sqlite::sqlite_error(&error, format!("mark lineage bootstrap: {error}"))
                    })?;
                let _ = optional_display_layout(transaction, || {
                    observation_turn::seed(transaction, seed)
                })?;
                for (ordinal, turn) in seed.turns().iter().enumerate() {
                    let _ = optional_display_layout(transaction, || {
                        reading::index_inherited_turn(transaction, seq_to_i64(ordinal as u64)?, turn)
                    })?;
                }
                for (ordinal, turn) in seed.turns().iter().enumerate() {
                    if turn.process_message_ids.is_empty() {
                        let id = ordinal.to_string();
                        if let Some(cursor) =
                            load_transcript_reference(transaction, "inherited_turn", &id)?
                        {
                            let _ = optional_display_layout(transaction, || {
                                observation::index::index_item(
                                    transaction,
                                    "inherited_turn",
                                    &id,
                                    TranscriptItem::InheritedTurn {
                                        provenance: turn.clone(),
                                    },
                                    cursor,
                                )
                            })?;
                        }
                    }
                }
            }
            Ok(())
        })
    }
    fn load_inherited_responses(
        &self,
    ) -> Result<Vec<crate::response::CompletedResponseProvenance>, ConversationStoreError> {
        let connection = self.lock()?;
        provenance::responses(&connection)
    }
    fn load_inherited_occupancy(
        &self,
    ) -> Result<Option<rustx_types::context::occupancy::ContextOccupancy>, ConversationStoreError>
    {
        let connection = self.lock()?;
        read_lineage_occupancy(&connection)
    }
    fn load_bootstrap_history(&self) -> Result<Vec<MessageBlock>, ConversationStoreError> {
        let connection = self.lock()?;
        let count: Option<i64> = connection
            .query_row(
                "SELECT coalesce(record->>'$.parent_ledger',record->>'$.seed.messages') FROM conversations WHERE rowid=rustx_conversation_row() AND json_type(record,'$.seed') IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("bootstrap history count: {error}"))
            })?;
        let Some(count) = count else {
            return Ok(Vec::new());
        };
        transcript::load_canonical_through(&connection, count)
    }
    fn unsettled_canonical_tool_calls(
        &self,
        limit: Option<usize>,
    ) -> Result<
        Vec<(
            rustx_types::message::types::ToolCallOccurrenceRef,
            ToolCallId,
        )>,
        ConversationStoreError,
    > {
        if limit == Some(0) {
            return Err(crate::context_resources::bound(
                "canonical unsettled occurrence read limit",
            ));
        }
        let connection = self.lock()?;
        Ok(tools::pending(&connection, 0, i64::MAX as u64, limit)?
            .into_iter()
            .map(|(_, occurrence, call)| (occurrence, call))
            .collect())
    }
    fn load_head(&self) -> Result<DurableConversationHead, ConversationStoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        let _stage = crate::sqlite::query_work::time_stage("load_head");
        self.read_transaction(|transaction| {
            #[cfg(any(test, feature = "test-hooks"))]
            if let Some(probe) = self.head_read_probe.lock().unwrap().take() {
                transaction
                    .query_row(
                        "SELECT (record->>'$.event_seq') FROM conversations WHERE rowid=rustx_conversation_row()",
                        [],
                        |row| row.get::<_, i64>(0),
                    )
                    .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
                probe();
            }
            let (frontier, checkpoint) = ledger::head_frontier(transaction, Some(&self.conn.history_cache))?;
            ledger::materialize_head(transaction, &frontier, checkpoint)
        })
    }
    fn validate_head(&self) -> Result<SurfaceRevision, ConversationStoreError> {
        self.read_transaction(|transaction| {
            ledger::validate_head(transaction, &self.conn.history_cache)
        })
    }
    fn recovery_order(
        &self,
        mut unresolved: BTreeSet<MessageId>,
    ) -> Result<Vec<MessageId>, ConversationStoreError> {
        self.read_transaction(|transaction| {
            let (frontier, checkpoint) =
                ledger::head_frontier(transaction, Some(&self.conn.history_cache))?;
            let mut ordered = Vec::with_capacity(unresolved.len());
            ledger::visit_active(transaction, &frontier, checkpoint.as_deref(), |value| {
                if let Some(id) = unresolved.take(&MessageId::new(value)) {
                    ordered.push(id);
                }
                Ok(())
            })?;
            ordered.extend(unresolved);
            Ok(ordered)
        })
    }
    fn messages_are_human_inputs(&self, ids: &[MessageId]) -> Result<bool, ConversationStoreError> {
        let connection = self.lock()?;
        let mut query = connection
            .prepare_cached(
                "SELECT json_extract(message_json, '$.id'),
                    json_extract(message_json, '$.role') = 'user'
                    AND json_extract(message_json, '$.source') = 'human'
                    AND json_extract(message_json, '$.kind') = 'message'
             FROM ledger_entries WHERE message_id = ?1",
            )
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("Ledger input authorship: {error}"))
            })?;
        for id in ids {
            let (stored_id, human): (String, bool) = query
                .query_row([id.as_str()], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()
                .map_err(|error| {
                    crate::sqlite::sqlite_error(&error, format!("Ledger input authorship: {error}"))
                })?
                .ok_or_else(|| {
                    ConversationStoreError::InvalidReference(format!("message {id} is unavailable"))
                })?;
            if stored_id != id.as_str() {
                return Err(ConversationStoreError::InvalidReference(format!(
                    "Ledger row for {id} contains a different message identity"
                )));
            }
            if !human {
                return Ok(false);
            }
        }
        Ok(!ids.is_empty())
    }
    fn load_messages(
        &self,
        ids: &[MessageId],
    ) -> Result<Vec<MessageBlock>, ConversationStoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        self.checkpoint_read_counts[0].fetch_add(ids.len(), Ordering::SeqCst);
        let connection = self.lock()?;
        ids.iter().map(|id| load_message(&connection, id)).collect()
    }
    fn message_transcript_cursor(
        &self,
        message_id: &MessageId,
    ) -> Result<Option<TranscriptCursor>, ConversationStoreError> {
        load_transcript_reference(&*self.lock()?, "message", message_id.as_str())
    }
    fn event_transcript_cursor(
        &self,
        event_id: &EventId,
    ) -> Result<Option<TranscriptCursor>, ConversationStoreError> {
        load_transcript_reference(&*self.lock()?, "attempt_terminal", event_id.as_str())
    }
    fn message_append_revision_by_locator(
        &self,
        locator: &rustx_types::observation::content::CanonicalContentLocator,
    ) -> Result<Option<SurfaceRevision>, ConversationStoreError> {
        let connection = self.lock()?;
        let position = content::canonical_position(&connection, locator)?;
        let revision: Option<u64> = connection
            .query_row(
                "SELECT message_ordinal FROM ledger_entries WHERE surface_revision=?1",
                [position],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(revision.map(SurfaceRevision::new))
    }
    fn message_append_revision(
        &self,
        message_id: &MessageId,
    ) -> Result<Option<SurfaceRevision>, ConversationStoreError> {
        let revision: Option<i64> = self
            .lock()?
            .query_row(
                "SELECT message_ordinal FROM ledger_entries WHERE message_id=?1 AND surface_revision IS NOT NULL",
                [message_id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("message append revision: {error}"))
            })?;
        revision
            .map(|value| nonnegative(value, "message append revision").map(SurfaceRevision::new))
            .transpose()
    }
    fn load_surface_history(
        &self,
        through: SurfaceRevision,
    ) -> Result<Vec<SurfaceOp>, ConversationStoreError> {
        let connection = self.lock()?;
        load_surface_history(&connection, through)
    }
    fn reconstruct_surface(
        &self,
        revision: SurfaceRevision,
    ) -> Result<Vec<MessageId>, ConversationStoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        self.checkpoint_read_counts[1].fetch_add(1, Ordering::SeqCst);
        let connection = self.lock()?;
        reconstruct_surface(&connection, revision)
    }
    fn load_surface_snapshot(
        &self,
        revision: SurfaceRevision,
    ) -> Result<Vec<MessageBlock>, ConversationStoreError> {
        let connection = self.lock()?;
        let ids = reconstruct_surface(&connection, revision)?;
        ids.iter().map(|id| load_message(&connection, id)).collect()
    }
    fn surface_boundary_header_page(
        &self,
        through: SurfaceRevision,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::SurfaceBoundaryHeaderPage, ConversationStoreError> {
        let connection = self.lock()?;
        observation::surface_boundaries(&connection, through, offset, limit)
    }
    fn surface_boundary_message_id(
        &self,
        boundary_revision: SurfaceRevision,
        locator: &rustx_types::observation::content::CanonicalContentLocator,
    ) -> Result<MessageId, ConversationStoreError> {
        let connection = self.lock()?;
        let position = content::canonical_position(&connection, locator)?;
        let id:Option<String>=connection.query_row("SELECT message_id FROM ledger_entries WHERE ordinary_user=1 AND message_ordinal<=?1 AND message_ordinal=?2",params![seq_to_i64(boundary_revision.get())?,position],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        id.map(MessageId::new).ok_or_else(|| {
            ConversationStoreError::InvalidReference(
                "Surface boundary locator/revision mismatch".into(),
            )
        })
    }
    fn canonical_boundary_message_id(
        &self,
        boundary_revision: SurfaceRevision,
        locator: &rustx_types::observation::content::CanonicalContentLocator,
    ) -> Result<MessageId, ConversationStoreError> {
        let connection = self.lock()?;
        let position = content::canonical_position(&connection, locator)?;
        let id: Option<String> = connection
            .query_row(
                "SELECT message_id FROM ledger_entries WHERE message_ordinal<=?1 AND message_ordinal=?2",
                params![seq_to_i64(boundary_revision.get())?, position],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        id.map(MessageId::new).ok_or_else(|| {
            ConversationStoreError::InvalidReference(
                "canonical boundary locator/revision mismatch".into(),
            )
        })
    }
    fn load_user_message_boundaries(
        &self,
        through: SurfaceRevision,
    ) -> Result<Vec<SurfaceUserMessageBoundary>, ConversationStoreError> {
        let connection = self.lock()?;
        load_user_message_boundaries(&connection, through)
    }
    fn load_user_message_boundaries_page(
        &self,
        through: SurfaceRevision,
        offset: usize,
        limit: usize,
    ) -> Result<SurfaceUserMessageBoundaryPage, ConversationStoreError> {
        let connection = self.lock()?;
        load_user_message_boundaries_page(&connection, through, offset, limit)
    }
    fn append_canonical(
        &self,
        message: &MessageBlock,
    ) -> Result<TranscriptCommitReceipt, ConversationStoreError> {
        let mut receipts = append_canonical_messages(self, std::slice::from_ref(message))?;
        Ok(receipts.remove(0))
    }
    fn append_canonical_batch(
        &self,
        messages: &[MessageBlock],
    ) -> Result<Vec<TranscriptCommitReceipt>, ConversationStoreError> {
        append_canonical_messages(self, messages)
    }
    fn append_canonical_with_event(
        &self,
        message: &MessageBlock,
        event: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCommitReceipt), ConversationStoreError> {
        validate_canonical_event_for_message(message, &event.event)?;
        let store = self.clone();
        let message = message.clone();
        let (persisted, receipt, validation) = self.write_batch(move |transaction| {
            let mut validation = append_validation::Batch::begin(&store.conn.append_validation);
            let (transcript_cursor, mut persisted) =
                validation.append_with(transaction, &message, None, false, |entry| {
                    #[cfg(any(test, feature = "test-hooks"))]
                    if Self::consume(&store.fail_event_remaining) {
                        return Err(storage("fault injected: canonical event journal commit"));
                    }
                    process_death::reach_event("before:canonical", &event.event);
                    persist_canonical_event_tx(
                        &store.conn.event_guard,
                        transaction,
                        &store.conversation_id,
                        event,
                        CanonicalCommit {
                            message: entry,
                            raw_arguments: None,
                            code_mode_store: None,
                        },
                    )
                })?;
            let mut receipt =
                canonical_observation_receipt(transaction, &store, &message, transcript_cursor)?;
            set_canonical_range(
                &mut receipt,
                Some((persisted.event.sequence, persisted.event.sequence)),
            );
            persisted.event.observation = if matches!(message, MessageBlock::Tool(_)) {
                observation_receipt::tool_results(
                    transaction,
                    std::slice::from_ref(&persisted.event),
                    std::slice::from_ref(&message),
                    Arc::clone(&receipt.observation),
                )
            } else {
                observation_receipt::canonical(
                    transaction,
                    &persisted.event,
                    Arc::clone(&receipt.observation),
                )
            }
            .map(EphemeralObservation::new);
            Ok((persisted, receipt, validation))
        })?;
        validation.after_commit();
        process_death::reach_event("after:canonical", &persisted.event.event);
        Ok((persisted.event, receipt))
    }
    fn commit_tool_completion(
        &self,
        completion: crate::ToolCompletion,
    ) -> Result<Vec<RuntimeEventEnvelope>, ConversationStoreError> {
        let store = self.clone();
        let persisted = self.write_batch(move |transaction| {
            store.persist_tool_completion(transaction, completion)
        })?;
        for event in &persisted {
            process_death::reach_event("after:event", &event.event);
        }
        Ok(persisted)
    }

    #[allow(clippy::too_many_lines)]
    fn commit_tool_result_batch(
        &self,
        messages: &[MessageBlock],
        events: &[RuntimeEventEnvelope],
        hooks: crate::hooks::ToolBatchHooks,
        handover: Option<crate::ToolRoundHandover>,
    ) -> Result<(Vec<RuntimeEventEnvelope>, Vec<TranscriptCommitReceipt>), ConversationStoreError>
    {
        if messages.len() != events.len() {
            return Err(storage("canonical event batch lengths differ"));
        }
        for (message, event) in messages.iter().zip(events) {
            validate_canonical_event_for_message(message, &event.event)?;
        }
        let store = self.clone();
        let messages = messages.to_vec();
        let events = events.to_vec();
        let (persisted, receipts, validation) = self.write_batch(move |transaction| {
            let mut validation = append_validation::Batch::begin(&store.conn.append_validation);
            let persist_round_event = |event: &RuntimeEventEnvelope| {
                process_death::reach_event("before:event", &event.event);
                super::journal::persist_event_tx(
                    &store.conn.event_guard,
                    transaction,
                    &store.conversation_id,
                    event.clone(),
                )
                .map(|entry| entry.event)
            };
            let mut script_receipt = None;
            let mut handover = handover;
            let mut completion = Vec::new();
            if let Some(round) = &mut handover {
                if let Some(update) = &round.code_mode_store {
                    validate_store_commit(transaction, &messages, update)?;
                }
                for outcome in round.completions.drain(..) {
                    completion.extend(store.persist_tool_completion(transaction, outcome)?);
                }
            }
            let update = handover
                .as_ref()
                .and_then(|round| round.code_mode_store.as_ref());
            let mut receipts = Vec::with_capacity(messages.len());
            let mut persisted = Vec::with_capacity(events.len());
            for (message, event) in messages.iter().zip(&events) {
                let (cursor, fact) =
                    validation.append_with(transaction, message, None, false, |entry| {
                        #[cfg(any(test, feature = "test-hooks"))]
                        if Self::consume(&store.fail_event_remaining) {
                            return Err(storage(
                                "fault injected: canonical batch event journal commit",
                            ));
                        }
                        persist_canonical_event_tx(
                            &store.conn.event_guard,
                            transaction,
                            &store.conversation_id,
                            event.clone(),
                            CanonicalCommit {
                                message: entry,
                                raw_arguments: None,
                                code_mode_store: update.and_then(|update| match message {
                                    MessageBlock::Tool(tool) if tool.occurrence == update.owner => {
                                        Some(&update.snapshot)
                                    }
                                    _ => None,
                                }),
                            },
                        )
                    })?;
                if let MessageBlock::Tool(tool) = message {
                    script_receipt = super::script::retire(
                        transaction,
                        store.conversation_id.as_str(),
                        &tool.occurrence,
                    )?
                    .or(script_receipt);
                }
                receipts.push(cursor);
                persisted.push(fact.event);
            }
            let range = persisted
                .first()
                .zip(persisted.last())
                .map(|(first, last)| (first.sequence, last.sequence));
            let receipts = canonical_observation_batch(
                transaction,
                &store,
                &messages
                    .iter()
                    .zip(receipts)
                    .map(|(message, cursor)| (message.id(), cursor))
                    .collect::<Vec<_>>(),
                range,
            )?;
            let shared = receipts
                .first()
                .and_then(|receipt| {
                    observation_receipt::tool_results(
                        transaction,
                        &persisted,
                        &messages,
                        Arc::clone(&receipt.observation),
                    )
                })
                .map(EphemeralObservation::new);
            for event in &mut persisted {
                event.observation.clone_from(&shared);
            }
            store.hook_journal().commit_batch(
                transaction,
                &messages,
                &hooks,
                &store.conn.hook_clock,
            )?;
            completion.append(&mut persisted);
            let mut persisted = completion;
            if let Some(round) = &handover {
                persisted.push(persist_round_event(&round.turn_completed)?);
                if let Some(next) = &round.next_turn {
                    let event = persist_round_event(next)?;
                    if let Some(receipt) = script_receipt {
                        super::script::handover(
                            transaction,
                            store.conversation_id.as_str(),
                            receipt,
                            &event,
                        )?;
                    }
                    persisted.push(event);
                }
            }
            process_death::reach("before:append_canonical_batch");
            Ok((persisted, receipts, validation))
        })?;
        validation.after_commit();
        process_death::reach("after:append_canonical_batch");
        for event in &persisted {
            process_death::reach_event("after:event", &event.event);
        }
        Ok((persisted, receipts))
    }
    #[allow(clippy::too_many_lines)]
    fn load_canonical(&self) -> Result<Vec<MessageBlock>, ConversationStoreError> {
        let connection = self.lock()?;
        load_canonical_rows(&connection)
    }
    fn load_canonical_page(
        &self,
        after_position: Option<u64>,
        limit: usize,
    ) -> Result<CanonicalMessagePage, ConversationStoreError> {
        let connection = self.lock()?;
        let after = after_position.unwrap_or(0);
        let limit = i64::try_from(limit).map_err(|_| storage("page limit is too large"))?;
        let mut statement = connection
            .prepare("SELECT message_ordinal,resolved_message_json,message_id FROM canonical_messages WHERE message_ordinal > ?1 ORDER BY message_ordinal LIMIT ?2")
            .map_err(|error| crate::sqlite::sqlite_error(&error,format!("canonical page: {error}")))?;
        let mut rows = statement.query(params![after, limit]).map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("canonical page query: {error}"))
        })?;
        let mut messages = Vec::new();
        let mut next = None;
        while let Some(row) = rows.next().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("canonical page row: {error}"))
        })? {
            let position: i64 = row
                .get(0)
                .map_err(|error| storage(format!("canonical position: {error}")))?;
            let json: String = row
                .get(1)
                .map_err(|error| storage(format!("canonical json: {error}")))?;
            let message: MessageBlock = decode(&json, "canonical page")?;
            let position_id = rustx_conversation::message_id_of(&message);
            let stored_id: String = row
                .get(2)
                .map_err(|error| storage(format!("canonical message id: {error}")))?;
            if position_id.as_str() != stored_id {
                return Err(ConversationStoreError::InvalidReference(format!(
                    "Ledger page row {stored_id} contains message {position_id}"
                )));
            }
            messages.push(message);
            next =
                Some(u64::try_from(position).map_err(|_| storage("negative canonical position"))?);
        }
        Ok(CanonicalMessagePage {
            messages,
            next_position: next,
        })
    }
    fn load_inspection_seed(&self) -> Result<crate::InspectionSeed, ConversationStoreError> {
        self.read_transaction(|transaction| {
            let revision = ledger::validate_head(transaction, &self.conn.history_cache)?;
            let ids = reconstruct_surface(transaction, revision)?;
            Ok(crate::InspectionSeed {
                messages: ids
                    .iter()
                    .map(|id| load_message(transaction, id))
                    .collect::<Result<_, _>>()?,
                canonical: load_canonical_rows(transaction)?,
                transcript: load_transcript_page(
                    transaction,
                    None,
                    TRANSCRIPT_BOOTSTRAP_PAGE_LIMIT,
                )?,
                journal_through: journal_prefix(transaction)?,
            })
        })
    }
    fn load_transcript_snapshot(
        &self,
        cut: &crate::TranscriptSnapshotCut,
    ) -> Result<TranscriptPage, ConversationStoreError> {
        let connection = self.lock()?;
        let messages = serde_json::to_string(&cut.messages).map_err(|e| storage(e.to_string()))?;
        let mut statement = connection
            .prepare(
                "SELECT t.position,t.native_reference_kind,t.native_reference_id FROM visible_transcript t
             WHERE (t.native_reference_kind='message'
               AND (t.position<=?1 OR t.native_reference_id IN (SELECT value FROM json_each(?2))))
             OR (t.native_reference_kind='inherited_turn' AND t.position<=?1)
             OR (t.native_reference_kind IN ('interaction_event','workflow_delivery','configuration_event','attempt_terminal') AND t.journal_position<=?3)
             ORDER BY t.position DESC LIMIT ?4",
            )
            .map_err(|e| storage(e.to_string()))?;
        let references = statement
            .query_map(
                params![
                    seq_to_i64(cut.bootstrap_through)?,
                    messages,
                    seq_to_i64(cut.journal_through)?,
                    TRANSCRIPT_BOOTSTRAP_PAGE_LIMIT + 1
                ],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .map_err(|e| storage(e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| storage(e.to_string()))?;
        let allowed: BTreeSet<_> = cut.messages.iter().map(MessageId::as_str).collect();
        let mut entries = Vec::new();
        for (position, kind, id) in references {
            let item = load_transcript_item(&connection, &kind, &id)?;
            let mut tool_calls = match &item {
                TranscriptItem::Message {
                    message: MessageBlock::Assistant(assistant),
                } => load_transcript_tools(&connection, assistant)?,
                _ => Vec::new(),
            };
            for tool in &mut tool_calls {
                let result =
                    tools::result_transcript(&connection, &tool.message_id, tool.block_index)?;
                if result.is_some_and(|(id, pos)| {
                    pos > cut.bootstrap_through && !allowed.contains(id.as_str())
                }) {
                    tool.result = None;
                }
            }
            entries.push(TranscriptEntry {
                cursor: TranscriptCursor::new(nonnegative(position, "transcript position")?),
                item,
                tool_calls,
            });
        }
        for (cursor, message) in &cut.pending {
            entries.retain(|entry| entry.cursor != *cursor);
            entries.push(TranscriptEntry {
                cursor: *cursor,
                item: TranscriptItem::Message {
                    message: MessageBlock::User(message.clone()),
                },
                tool_calls: Vec::new(),
            });
        }
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.cursor));
        let more = entries.len() > TRANSCRIPT_BOOTSTRAP_PAGE_LIMIT;
        entries.truncate(TRANSCRIPT_BOOTSTRAP_PAGE_LIMIT);
        let next_cursor = more.then(|| entries.last().unwrap().cursor);
        entries.reverse();
        Ok(TranscriptPage {
            inherited_through: inherited_transcript_through(&connection)?,
            entries,
            next_cursor,
        })
    }
    fn capture_history_scope(
        &self,
    ) -> Result<crate::history::ConversationHistoryScope, ConversationStoreError> {
        super::history::capture_history_scope(self)
    }
    fn read_history_items(
        &self,
        scope: &crate::history::ConversationHistoryScope,
        message_ids: &[MessageId],
        around: usize,
    ) -> Result<Vec<crate::history::CanonicalHistoryRecord>, ConversationStoreError> {
        super::history::read_history_items(self, scope, message_ids, around)
    }
    fn read_history_range(
        &self,
        scope: &crate::history::ConversationHistoryScope,
        from_ordinal: Option<u64>,
        to_ordinal: Option<u64>,
        after_ordinal: Option<u64>,
        limit: usize,
    ) -> Result<crate::history::CanonicalHistoryPage, ConversationStoreError> {
        super::history::read_history_range(
            self,
            scope,
            from_ordinal,
            to_ordinal,
            after_ordinal,
            limit,
        )
    }
    fn read_history_tail(
        &self,
        scope: &crate::history::ConversationHistoryScope,
        count: usize,
    ) -> Result<crate::history::CanonicalHistoryTailPage, ConversationStoreError> {
        super::history::read_history_tail(self, scope, count)
    }
    fn resolve_history_ordinals(
        &self,
        scope: &crate::history::ConversationHistoryScope,
        message_ids: &[MessageId],
    ) -> Result<std::collections::BTreeMap<MessageId, u64>, ConversationStoreError> {
        super::history::resolve_history_ordinals(self, scope, message_ids)
    }
    fn load_transcript_page(
        &self,
        before: Option<TranscriptCursor>,
        limit: usize,
    ) -> Result<TranscriptPage, ConversationStoreError> {
        self.read_transaction(|transaction| load_transcript_page(transaction, before, limit))
    }
}

pub fn canonical_observation_receipt(
    connection: &Connection,
    store: &SqliteConversationStore,
    message: &MessageBlock,
    transcript_cursor: Option<TranscriptCursor>,
) -> Result<TranscriptCommitReceipt, ConversationStoreError> {
    let mut receipts = canonical_observation_batch(
        connection,
        store,
        &[(message.id(), transcript_cursor)],
        None,
    )?;
    Ok(receipts.remove(0))
}

pub fn set_canonical_range(receipt: &mut TranscriptCommitReceipt, range: Option<(u64, u64)>) {
    Arc::make_mut(&mut receipt.observation).journal_range = range;
}

pub fn canonical_observation_batch(
    connection: &Connection,
    store: &SqliteConversationStore,
    items: &[(&MessageId, Option<TranscriptCursor>)],
    journal_range: Option<(u64, u64)>,
) -> Result<Vec<TranscriptCommitReceipt>, ConversationStoreError> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let mut read_cut = observation::cut(connection, &store.conversation_id)?;
    let through = read_cut.read.journal;
    let mut stamped = false;
    let mut source_unavailable = false;
    let mut positions = Vec::with_capacity(items.len());
    for (id, _) in items {
        let (position, journal): (u64, u64) = connection
            .query_row_cached(
                "SELECT message_ordinal,header_journal FROM conversation_entries WHERE message_id=?1",
                [id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        if journal != through {
            stamped = true;
            source_unavailable |= connection
                .execute_cached(
                    "UPDATE entries SET header_journal=?1 WHERE conversation_id=rustx_conversation_row() AND message_ordinal=?2",
                    params![through, position],
                )
                .is_err();
        }
        positions.push(position);
    }
    let first_position = *positions.first().expect("nonempty canonical batch");
    let last_position = *positions.last().expect("nonempty canonical batch");
    if stamped {
        read_cut = observation::cut(connection, &store.conversation_id)?;
    }
    let head = match observation::receipt_headers(connection, &read_cut) {
        Ok(headers) if !source_unavailable => headers,
        _ => {
            source_unavailable = true;
            Vec::new()
        }
    };
    let scalars = complete_canonical_scalars(connection, &read_cut).unwrap_or_else(|_| {
        source_unavailable = true;
        CanonicalSourceScalars::default()
    });
    let batch = Arc::new(crate::CanonicalObservationBatch {
        native_release_sequence: None,
        source_unavailable,
        todos: scalars.todos,
        read_cut,
        journal_range,
        first_position,
        last_position,
        count: items.len() as u64,
        last_transcript: items.iter().filter_map(|(_, cursor)| *cursor).max(),
        head,
        human_activity_at: scalars.human_activity_at,
        has_opening_user: scalars.has_opening_user,
        first_human_position: scalars.first_human_position,
        opening_preview: scalars.opening_preview,
    });
    Ok(items
        .iter()
        .zip(positions)
        .enumerate()
        .map(
            |(ordinal, ((_, transcript_cursor), ledger_position))| TranscriptCommitReceipt {
                transcript_cursor: *transcript_cursor,
                ledger_position,
                ordinal: ordinal as u64,
                observation: Arc::clone(&batch),
            },
        )
        .collect())
}

#[derive(Default)]
pub struct CanonicalSourceScalars {
    pub human_activity_at: Option<chrono::DateTime<Utc>>,
    pub has_opening_user: bool,
    pub first_human_position: Option<u64>,
    pub opening_preview: Option<String>,
    pub todos: Option<crate::NativeTodoObservation>,
}

pub const HUMAN_ACTIVITY_SQL: &str = "SELECT human_activity_max_seconds,human_activity_max_nanos FROM entries INDEXED BY entries_human_activity_idx WHERE conversation_id=rustx_conversation_row() AND human_activity_at IS NOT NULL AND message_ordinal<=?1 ORDER BY message_ordinal DESC LIMIT 1";

pub fn complete_canonical_scalars(
    connection: &Connection,
    cut: &crate::observation::ObservationReadCut,
) -> Result<CanonicalSourceScalars, ConversationStoreError> {
    let activity: Option<(i64, u32)> = connection
        .query_row_cached(HUMAN_ACTIVITY_SQL, [cut.ledger_through], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let opening: Option<Option<String>> = connection.query_row_cached(
        "SELECT opening_preview FROM entries INDEXED BY entries_opening_idx WHERE conversation_id=rustx_conversation_row() AND ordinary_user=1 AND message_ordinal<=?1 ORDER BY message_ordinal LIMIT 1",
        [cut.ledger_through], |row| row.get(0),
    ).optional().map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let first_human_position = connection.query_row_cached("SELECT message_ordinal FROM entries INDEXED BY entries_first_human_idx WHERE conversation_id=rustx_conversation_row() AND ordinary_human=1 AND message_ordinal<=?1 ORDER BY message_ordinal LIMIT 1",[cut.ledger_through],|row|row.get::<_,u64>(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    Ok(CanonicalSourceScalars {
        human_activity_at: activity
            .map(|(seconds, nanos)| {
                chrono::DateTime::from_timestamp(seconds, nanos)
                    .ok_or_else(|| storage("native human activity timestamp unavailable"))
            })
            .transpose()?,
        has_opening_user: opening.is_some(),
        first_human_position,
        opening_preview: opening.flatten(),
        todos: observation_state::todo_head(connection, 0, cut.ledger_through)?,
    })
}

pub fn append_canonical_messages(
    store: &SqliteConversationStore,
    messages: &[MessageBlock],
) -> Result<Vec<TranscriptCommitReceipt>, ConversationStoreError> {
    if messages.is_empty() {
        return Ok(Vec::new());
    }
    let owner = store.clone();
    let messages = messages.to_vec();
    let (receipts, validation) = store.write_batch(move |transaction| {
        let mut validation = append_validation::Batch::begin(&owner.conn.append_validation);
        let mut receipts = Vec::with_capacity(messages.len());
        for message in &messages {
            receipts.push(validation.append(transaction, message, None)?);
        }
        let receipts = canonical_observation_batch(
            transaction,
            &owner,
            &messages
                .iter()
                .zip(receipts)
                .map(|(message, cursor)| (message.id(), cursor))
                .collect::<Vec<_>>(),
            None,
        )?;
        Ok((receipts, validation))
    })?;
    validation.after_commit();
    Ok(receipts)
}

pub fn ordinary_user_by_id(
    connection: &Connection,
    id: &MessageId,
) -> Result<bool, ConversationStoreError> {
    connection
        .prepare_cached("SELECT ordinary_user FROM ledger_entries WHERE message_id=?1")
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        .query_row([id.as_str()], |row| row.get(0))
        .optional()
        .map(|value| value.unwrap_or(false))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))
}

#[cfg(any(test, feature = "test-hooks"))]
use crate::ConversationStore;

#[cfg(any(test, feature = "test-hooks"))]
pub fn append_assistant_history_fixture(
    store: &SqliteConversationStore,
    history: &[(
        rustx_types::message::types::AssistantMessageBlock,
        RuntimeEventEnvelope,
    )],
) -> Result<(), ConversationStoreError> {
    let mut connection = store.lock()?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("Assistant history fixture: {error}"))
        })?;
    ensure_surface_head(&transaction)?;
    let mut head = load_head(&transaction)?;
    for (assistant, event) in history {
        if !assistant
            .content
            .iter()
            .all(|block| matches!(block, AssistantContentBlock::Text(_)))
        {
            return Err(storage("the Assistant history fixture accepts only text"));
        }
        let message = MessageBlock::Assistant(assistant.clone());
        validate_canonical_event_for_message(&message, &event.event)?;
        head.active_message_ids.push(assistant.id.clone());
        head.revision = head.revision.next();
        ledger::append_message_entry(
            &transaction,
            &message,
            head.revision,
            None,
            false,
            |entry| {
                persist_canonical_event_tx(
                    &store.conn.event_guard,
                    &transaction,
                    store.conversation_id(),
                    event.clone(),
                    CanonicalCommit {
                        message: entry,
                        raw_arguments: None,
                        code_mode_store: None,
                    },
                )
            },
        )?;
    }
    update_surface_head(
        &transaction,
        head.revision,
        head.compaction_generation,
        None,
    )?;
    load_head(&transaction)?;
    transaction.commit().map_err(|error| {
        crate::sqlite::sqlite_error(&error, format!("Assistant history fixture commit: {error}"))
    })
}

pub(super) const EMPTY_SEED: &str = r#"{"messages":0,"turns":0,"transcript":0}"#;
pub const INHERITED_OCCUPANCY_SQL: &str = "SELECT record->>'$.initialized',record->'$.seed' FROM conversations WHERE rowid=rustx_conversation_row()";

#[derive(serde::Deserialize)]
pub(super) struct SeedRecord {
    pub(super) messages: u64,
    pub(super) turns: i64,
    pub(super) responses: i64,
    pub(super) history_digest: String,
    pub(super) provenance_digest: String,
    #[serde(rename = "occupancy_json")]
    occupancy: Box<serde_json::value::RawValue>,
    occupancy_digest: String,
}

pub(super) fn read_seed(
    connection: &Connection,
) -> Result<Option<SeedRecord>, ConversationStoreError> {
    let (initialized, seed): (i64, Option<String>) = connection
        .query_row_cached(INHERITED_OCCUPANCY_SQL, [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(|error| super::sqlite_error(&error, format!("bootstrap identity: {error}")))?;
    match (initialized, seed) {
        (0, None) => Ok(None),
        (1, Some(seed)) if seed == EMPTY_SEED => {
            let history_digest = initial_history_digest(&[])?;
            Ok(Some(SeedRecord {
                messages: 0,
                turns: 0,
                responses: 0,
                provenance_digest: provenance::counts_digest(&history_digest, 0, 0),
                occupancy: decode("null", "empty bootstrap occupancy")?,
                occupancy_digest: inherited_occupancy_digest(0, &history_digest, "null"),
                history_digest,
            }))
        }
        (1, Some(seed)) => decode(&seed, "bootstrap identity").map(Some),
        _ => Err(storage(
            "missing or inconsistent immutable bootstrap metadata",
        )),
    }
}

#[must_use]
pub fn inherited_occupancy_digest(count: u64, history_digest: &str, occupancy: &str) -> String {
    use std::fmt::Write as _;
    let mut hasher = Sha256::new();
    hasher.update(b"rustx-inherited-occupancy-v1\n");
    hasher.update(count.to_be_bytes());
    hasher.update(history_digest.as_bytes());
    hasher.update(occupancy.as_bytes());
    let mut digest = String::new();
    for byte in hasher.finalize() {
        let _ = write!(digest, "{byte:02x}");
    }
    digest
}

pub(super) fn read_lineage_occupancy(
    connection: &Connection,
) -> Result<Option<rustx_types::context::occupancy::ContextOccupancy>, ConversationStoreError> {
    if let Some(parent) = super::forks::history(connection)? {
        return Ok(parent.occupancy.clone());
    }
    read_inherited_occupancy(connection)
}

pub fn read_inherited_occupancy(
    connection: &Connection,
) -> Result<Option<rustx_types::context::occupancy::ContextOccupancy>, ConversationStoreError> {
    let Some(seed) = read_seed(connection)? else {
        return Ok(None);
    };
    verify_occupancy(&seed)
}

fn verify_occupancy(
    seed: &SeedRecord,
) -> Result<Option<rustx_types::context::occupancy::ContextOccupancy>, ConversationStoreError> {
    let json = seed.occupancy.get();
    if seed.occupancy_digest
        != inherited_occupancy_digest(seed.messages, &seed.history_digest, json)
    {
        return Err(storage("inconsistent immutable bootstrap occupancy"));
    }
    let reading: Option<rustx_types::context::occupancy::ContextOccupancy> =
        decode(json, "bootstrap occupancy")?;
    if let Some(reading) = &reading {
        reading
            .validate()
            .map_err(|message| ConversationStoreError::InvalidReference(message.into()))?;
    }
    Ok(reading)
}

const BOOTSTRAP_DOMAIN: &[u8] = b"rustx-bootstrap-v2\n";

fn hash_seed_message(
    hash: &mut Sha256,
    message: &MessageBlock,
) -> Result<(), ConversationStoreError> {
    let bytes = serde_json::to_vec(message)
        .map_err(|error| storage(format!("serialize bootstrap: {error}")))?;
    hash.update((bytes.len() as u64).to_be_bytes());
    hash.update(bytes);
    Ok(())
}

pub fn initial_history_digest(messages: &[MessageBlock]) -> Result<String, ConversationStoreError> {
    let mut hash = Sha256::new_with_prefix(BOOTSTRAP_DOMAIN);
    for message in messages {
        hash_seed_message(&mut hash, message)?;
    }
    Ok(format!("{:x}", hash.finalize()))
}

impl SqliteConversationStore {
    fn persist_tool_completion(
        &self,
        transaction: &rusqlite::Transaction<'_>,
        completion: crate::ToolCompletion,
    ) -> Result<Vec<RuntimeEventEnvelope>, ConversationStoreError> {
        use rustx_types::events::types::RuntimeEvent;
        let terminal = &completion.completed;
        let RuntimeEvent::ToolExecutionCompleted {
            tool_call_id: call,
            tool_id: tool,
            ..
        } = &terminal.event
        else {
            return Err(ConversationStoreError::InvalidReference(
                "expected a tool execution completion".into(),
            ));
        };
        for fact in &completion.facts {
            let same_executor = matches!(&fact.event,
                RuntimeEvent::ToolExecutionProgress { tool_call_id, tool_id, execution_id: None, .. }
                | RuntimeEvent::ToolExecutionDeadlineFired { tool_call_id, tool_id, .. }
                | RuntimeEvent::ToolExecutionCancellationRequested { tool_call_id, tool_id, .. }
                | RuntimeEvent::ToolExecutionSettlementObserved { tool_call_id, tool_id, .. }
                | RuntimeEvent::ToolExecutionSettlementControlFailed { tool_call_id, tool_id, .. }
                if tool_call_id == call && tool_id == tool);
            if !same_executor
                || fact.attempt_id != terminal.attempt_id
                || fact.turn_id != terminal.turn_id
            {
                return Err(ConversationStoreError::InvalidReference(
                    "tool completion facts belong to a different executor".into(),
                ));
            }
        }
        completion
            .facts
            .into_iter()
            .chain([completion.completed])
            .map(|event| {
                process_death::reach_event("before:event", &event.event);
                persist_event_tx(
                    &self.conn.event_guard,
                    transaction,
                    &self.conversation_id,
                    event,
                )
                .map(|entry| entry.event)
            })
            .collect()
    }

    /// A point lookup in the native Ledger, without loading the message or Surface.
    pub fn ordinary_human_boundary(
        &self,
        locator: &CanonicalContentLocator,
    ) -> Result<Option<OrdinaryHumanBoundary>, ConversationStoreError> {
        let connection = self.lock()?;
        match locator {
            CanonicalContentLocator::ByWorkflowDelivery { .. } => Ok(None),
            CanonicalContentLocator::ByMessageId { message_id } => select_ordinary_human_boundary(
                &connection,
                "SELECT message_id,message_ordinal,surface_revision FROM ledger_entries
                 WHERE message_id=?1 AND ordinary_human=1 AND surface_revision IS NOT NULL",
                [message_id.as_str()],
            ),
            CanonicalContentLocator::ByLedgerPosition { position } => {
                select_ordinary_human_boundary(
                    &connection,
                    "SELECT message_id,message_ordinal,surface_revision FROM ledger_entries
                     WHERE message_ordinal=?1 AND ordinary_human=1 AND surface_revision IS NOT NULL",
                    [position],
                )
            }
        }
    }

    /// A before-cut branch inherits a fixed bootstrap prefix. Its replacement is
    /// the first ordinary human prompt committed to the Surface past that prefix.
    pub fn first_local_human_boundary(
        &self,
    ) -> Result<Option<OrdinaryHumanBoundary>, ConversationStoreError> {
        let connection = self.lock()?;
        select_ordinary_human_boundary(
            &connection,
            "SELECT message_id,message_ordinal,surface_revision
             FROM entries INDEXED BY entries_first_human_idx
             WHERE conversation_id=rustx_conversation_row() AND ordinary_human=1 AND message_ordinal>(SELECT coalesce(record->>'$.parent_ledger',record->>'$.seed.messages') FROM conversations WHERE rowid=rustx_conversation_row() AND json_type(record,'$.seed') IS NOT NULL)
                 AND surface_revision IS NOT NULL
             ORDER BY message_ordinal LIMIT 1",
        [],
        )
    }

    pub fn verify_bootstrap_prefix(
        &self,
        retained_through: u64,
    ) -> Result<(), ConversationStoreError> {
        let count = self.lineage_seed_count()?;
        if count != retained_through {
            return Err(storage(
                "native branch seed disagrees with the retained prefix",
            ));
        }
        Ok(())
    }

    /// The committed inherited prefix, with no local Journal facts of its own.
    pub fn lineage_seed_count(&self) -> Result<u64, ConversationStoreError> {
        let connection = self.lock()?;
        connection
            .query_row_cached(
                "SELECT coalesce(record->>'$.parent_ledger', record->>'$.seed.messages') FROM conversations WHERE rowid=rustx_conversation_row() AND json_type(record,'$.seed') IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| super::sqlite_error(&error, format!("native branch seed: {error}")))?
            .ok_or_else(|| storage("native branch seed is unavailable"))
    }

    pub fn lineage_previous_request(
        &self,
        through: u64,
    ) -> Result<Option<crate::observation::TraceRequestPredecessorHeader>, ConversationStoreError>
    {
        let connection = self.lock()?;
        super::observation_trace::previous_primary(&connection, through, through)
    }

    /// Immutable observation cut bounded to the canonical Ledger prefix through
    /// `ledger_through`. The Journal ends before adoption of the first omitted
    /// message, retaining settlement facts for the last included turn.
    /// Every other frontier is derived from that retained prefix, so later
    /// turns on the source version never move a cut a client already holds.
    /// This is the source-owned fence for composed lineage trace reads; it is
    /// never execution or recovery authority.
    pub fn observation_prefix_cut(
        &self,
        ledger_through: u64,
    ) -> Result<crate::observation::ObservationReadCut, ConversationStoreError> {
        let connection = self.lock()?;
        let actual = observation::cut(&connection, &self.conversation_id)?;
        if ledger_through > actual.ledger_through {
            return Err(storage("lineage prefix beyond native Ledger"));
        }
        let ledger_through = whole_ledger_prefix(&connection, ledger_through)?;
        let journal =
            historical_prefix_journal(&connection, &self.conversation_id, ledger_through)?;
        prefix_cut(&connection, &actual, ledger_through, journal)
    }

    /// Reconstruct a fork edge captured in this Conversation's Journal coordinate space.
    pub fn observation_fork_cut(
        &self,
        ledger_through: u64,
        journal_through: u64,
    ) -> Result<crate::observation::ObservationReadCut, ConversationStoreError> {
        let connection = self.lock()?;
        let actual = observation::cut(&connection, &self.conversation_id)?;
        if ledger_through > actual.ledger_through || journal_through > actual.read.journal {
            return Err(storage("fork cut beyond native history"));
        }
        if ledger_through != whole_ledger_prefix(&connection, ledger_through)? {
            return Err(storage("fork cut splits a shared adoption"));
        }
        prefix_cut(&connection, &actual, ledger_through, journal_through)
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn canonical_scalar_sources_match(
        &self,
        expected: &crate::CanonicalObservationBatch,
    ) -> Result<bool, ConversationStoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, &expected.read_cut)?;
        let actual = complete_canonical_scalars(&connection, &expected.read_cut)?;
        Ok(actual.human_activity_at == expected.human_activity_at
            && actual.has_opening_user == expected.has_opening_user
            && actual.first_human_position == expected.first_human_position
            && actual.opening_preview == expected.opening_preview
            && actual.todos == expected.todos)
    }
}

pub(super) fn historical_prefix_journal(
    connection: &Connection,
    conversation_id: &ConversationId,
    ledger_through: u64,
) -> Result<u64, ConversationStoreError> {
    let journal_at = |position| -> Result<Option<u64>, ConversationStoreError> {
        connection
            .query_row_cached(
                "SELECT CASE WHEN conversation_id=rustx_conversation_row() THEN header_journal ELSE 0 END FROM ledger_entries WHERE message_ordinal=?1 AND header_json IS NOT NULL",
                [position],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| {
                super::sqlite_error(&error, format!("lineage prefix provenance: {error}"))
            })
    };
    let retained = if ledger_through == 0 {
        0
    } else {
        journal_at(ledger_through)?
            .ok_or_else(|| storage("lineage prefix journal provenance unavailable"))?
    };
    let settled = if ledger_through == 0 {
        None
    } else {
        message_turn_end(connection, conversation_id, ledger_through)?
    };
    let next = match message_turn_lead(connection, ledger_through + 1)? {
        Some(start) if start > retained => Some(start),
        _ => journal_at(ledger_through + 1)?.filter(|sequence| *sequence > retained),
    };
    let journal = match settled {
        Some(settled) => next.map_or(settled.max(retained), |excluded| {
            settled.max(retained).min(excluded.saturating_sub(1))
        }),
        None => next.map_or(retained, |excluded| {
            retained.max(excluded.saturating_sub(1))
        }),
    };
    Ok(journal)
}

const WHOLE_LEDGER_PREFIX_SQL: &str = "
    WITH boundary AS MATERIALIZED (
        SELECT id, conversation_id, message_ordinal, header_journal, record->>'$.inherited_adoption' AS inherited
        FROM ledger_entries WHERE message_ordinal BETWEEN ?1 AND ?1+1
    )
    SELECT coalesce(
        (SELECT inherited FROM boundary WHERE message_ordinal=?1+1),
        (SELECT min(m.message_ordinal)
         FROM boundary l CROSS JOIN boundary r
         CROSS JOIN entries a ON a.conversation_id=l.conversation_id AND a.wire_sequence=l.header_journal
         CROSS JOIN json_each(a.event_json,'$.event.message_ids') member
         CROSS JOIN entries m INDEXED BY entries_message_id ON m.conversation_id=l.conversation_id
              AND m.message_id=member.value AND m.id<=max(l.id,r.id)
         WHERE l.message_ordinal=?1 AND r.message_ordinal=?1+1 AND r.conversation_id=l.conversation_id
           AND r.header_journal=l.header_journal AND a.event_kind='inbound_turn_adopted'))";

pub(super) fn whole_ledger_prefix(
    connection: &Connection,
    through: u64,
) -> Result<u64, ConversationStoreError> {
    let first: Option<u64> = connection
        .query_row_cached(WHOLE_LEDGER_PREFIX_SQL, [seq_to_i64(through)?], |row| {
            row.get(0)
        })
        .map_err(|error| super::sqlite_error(&error, "read adoption boundary"))?;
    Ok(first.map_or(through, |first| first - 1))
}

const PREFIX_TRANSCRIPT_SQL: &str = "
    WITH RECURSIVE chain(id, ordinal, through) AS (
        SELECT rustx_conversation_row(), ?1, 9223372036854775807
        UNION ALL
        SELECT c.parent_id, min(chain.ordinal, c.record->>'$.parent_ledger'),
               min(chain.through, c.parent_through)
        FROM chain JOIN conversations c ON c.id=chain.id
        WHERE c.parent_id<c.id
    )
    SELECT m.id FROM chain CROSS JOIN entries m ON m.id=(
        SELECT e.id FROM entries e INDEXED BY entries_transcript_position_idx
        WHERE e.conversation_id=chain.id AND e.transcript_kind='message'
          AND e.message_ordinal<=chain.ordinal AND e.id<=chain.through
        ORDER BY e.message_ordinal DESC LIMIT 1
    ) ORDER BY m.message_ordinal DESC LIMIT 1";

fn prefix_cut(
    connection: &Connection,
    actual: &crate::observation::ObservationReadCut,
    ledger_through: u64,
    journal: u64,
) -> Result<crate::observation::ObservationReadCut, ConversationStoreError> {
    let transcript: Option<i64> = connection
        .query_row_cached(
            PREFIX_TRANSCRIPT_SQL,
            [seq_to_i64(ledger_through)?],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| {
            super::sqlite_error(&error, format!("lineage prefix transcript: {error}"))
        })?;
    let transcript = transcript
        .map(|value| nonnegative(value, "lineage prefix transcript"))
        .transpose()?
        .unwrap_or(0);
    let transcript_total = super::forks::transcript_rank(connection, transcript)?;
    let through: u64 = connection
        .query_row_cached(
            "SELECT max(
               coalesce((SELECT position FROM ledger_entries WHERE message_ordinal=?1),0),
               coalesce((SELECT position FROM conversation_entries WHERE wire_sequence=?2),0),?3)",
            params![ledger_through, journal, transcript],
            |row| row.get(0),
        )
        .map_err(|error| super::sqlite_error(&error, "read lineage position"))?;
    let surface_revision = SurfaceRevision::new(ledger_through);
    let read = crate::reading::ConversationReadCut {
        conversation_id: actual.read.conversation_id.clone(),
        through,
        journal,
        transcript,
        mutation_revision: 0,
        ledger_through,
        surface_revision,
        transcript_total,
        pending_through: 0,
        pending_total: 0,
    };
    Ok(crate::observation::ObservationReadCut {
        read,
        ledger_through,
        transcript_total,
        surface_revision,
        inherited_through: actual.inherited_through,
    })
}

const MESSAGE_FRONTIER_SQL: &str = "SELECT message_id,CASE WHEN header_json IS NOT NULL THEN header_journal END FROM ledger_entries WHERE message_ordinal=?1";

const MESSAGE_ATTEMPT_SQL: &str = "SELECT wire_sequence,attempt_id FROM entries INDEXED BY entries_journal_message_id_kind_idx WHERE conversation_id=rustx_conversation_row() AND event_message_id=?1 AND wire_conversation_id=?2 AND attempt_id IS NOT NULL ORDER BY wire_sequence ASC LIMIT 1";

const ATTEMPT_FIRST_SQL: &str = concat!(
    "SELECT MIN(wire_sequence) FROM entries INDEXED BY entries_journal_attempt_kind_idx WHERE conversation_id=rustx_conversation_row() AND attempt_key = ",
    crate::sqlite::event_owner_key::attempt_parameter!("?1"),
    " AND wire_sequence IS NOT NULL"
);

const ATTEMPT_END_SQL: &str = concat!(
    "SELECT MAX(wire_sequence) FROM entries INDEXED BY entries_journal_attempt_kind_idx WHERE conversation_id=rustx_conversation_row() AND attempt_key = ",
    crate::sqlite::event_owner_key::attempt_parameter!("?1"),
    " AND wire_sequence IS NOT NULL AND event_kind_key IN (x'0008','attempt_cancelled','attempt_timed_out',",
    "'attempt_limit_exceeded','attempt_failed')"
);

struct MessageLineage {
    message: String,
    frontier: u64,
    adopted_attempt: Option<String>,
}

fn message_lineage(
    connection: &Connection,
    ledger_position: u64,
) -> Result<Option<MessageLineage>, ConversationStoreError> {
    let row: Option<(String, Option<i64>)> = connection
        .query_row_cached(
            MESSAGE_FRONTIER_SQL,
            [seq_to_i64(ledger_position)?],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| super::sqlite_error(&error, format!("lineage turn identity: {error}")))?;
    let Some((message, frontier)) = row else {
        return Ok(None);
    };
    let frontier = frontier
        .map(|value| nonnegative(value, "lineage turn frontier"))
        .transpose()?
        .unwrap_or(0);
    let adopted_attempt = if frontier > 0 {
        connection
            .query_row_cached(
                "SELECT event_kind,attempt_id FROM conversation_entries WHERE wire_sequence=?1",
                [seq_to_i64(frontier)?],
                |row| {
                    let kind: String = row.get(0)?;
                    let attempt: Option<String> = row.get(1)?;
                    Ok((kind == "inbound_turn_adopted")
                        .then_some(attempt)
                        .flatten())
                },
            )
            .optional()
            .map_err(|error| {
                super::sqlite_error(&error, format!("lineage turn adoption: {error}"))
            })?
            .flatten()
    } else {
        None
    };
    Ok(Some(MessageLineage {
        message,
        frontier,
        adopted_attempt,
    }))
}

fn message_attempt(
    connection: &Connection,
    conversation: &ConversationId,
    ledger_position: u64,
) -> Result<Option<String>, ConversationStoreError> {
    let Some(lineage) = message_lineage(connection, ledger_position)? else {
        return Ok(None);
    };
    if lineage.adopted_attempt.is_some() {
        return Ok(lineage.adopted_attempt);
    }
    let direct: Option<(i64, String)> = connection
        .query_row_cached(
            MESSAGE_ATTEMPT_SQL,
            params![lineage.message, conversation.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| {
            super::sqlite_error(&error, format!("lineage turn message attempt: {error}"))
        })?;
    Ok(direct.map(|(_, attempt)| attempt))
}

fn message_turn_lead(
    connection: &Connection,
    ledger_position: u64,
) -> Result<Option<u64>, ConversationStoreError> {
    let Some(lineage) = message_lineage(connection, ledger_position)? else {
        return Ok(None);
    };
    let Some(attempt) = lineage.adopted_attempt else {
        return Ok(None);
    };
    let start: Option<u64> = connection
        .query_row_cached(ATTEMPT_FIRST_SQL, [attempt.as_str()], |row| row.get(0))
        .map_err(|error| {
            super::sqlite_error(&error, format!("lineage turn lead start: {error}"))
        })?;
    Ok(start.filter(|start| *start < lineage.frontier))
}

fn message_turn_end(
    connection: &Connection,
    conversation: &ConversationId,
    ledger_position: u64,
) -> Result<Option<u64>, ConversationStoreError> {
    let Some(attempt) = message_attempt(connection, conversation, ledger_position)? else {
        return Ok(None);
    };
    let settled: Option<u64> = connection
        .query_row_cached(ATTEMPT_END_SQL, [attempt.as_str()], |row| row.get(0))
        .map_err(|error| {
            super::sqlite_error(&error, format!("lineage turn settlement: {error}"))
        })?;
    Ok(settled)
}

fn select_ordinary_human_boundary(
    connection: &Connection,
    sql: &'static str,
    args: impl rusqlite::Params,
) -> Result<Option<OrdinaryHumanBoundary>, ConversationStoreError> {
    connection
        .query_row_cached(sql, args, |row| {
            Ok(OrdinaryHumanBoundary {
                message_id: MessageId::new(row.get::<_, String>(0)?),
                position: row.get(1)?,
                surface_revision: SurfaceRevision::new(row.get(2)?),
            })
        })
        .optional()
        .map_err(|error| super::sqlite_error(&error, format!("ordinary human boundary: {error}")))
}

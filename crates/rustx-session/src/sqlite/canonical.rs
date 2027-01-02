//! The canonical Message Ledger, Surface, and transcript domain.

use crate::sqlite::statements::FixedStatements;

#[cfg(test)]
mod tests;

use rusqlite::OptionalExtension;
use sha2::Digest;
pub mod ledger;

pub struct ForkEditor {
    pub source: ConversationId,
    pub blocks: Vec<rustx_transcript::message::types::UserContentBlock>,
}

pub enum EditorBlock {
    Text(rustx_observation::content::ContentChunk),
    Upload(rustx_transcript::message::content::UploadedFileRef),
}

mod settlement;
pub(super) mod tools;
pub mod transcript;

#[cfg(any(test, feature = "test-hooks"))]
use self::ledger::load_head;
use self::ledger::{
    load_message, load_surface_history, load_transcript_reference, reconstruct_surface,
};
use self::transcript::{
    inherited_transcript_through, load_canonical_rows, load_transcript_item, load_transcript_page,
    load_transcript_tools, load_user_message_boundaries, load_user_message_boundaries_page,
};

use super::{
    Session, content, decode, encode, journal_prefix, nonnegative, observation, observation_state,
    observation_tools, observation_turn, optional_display_layout, projection, provenance,
    seq_to_i64, storage,
};
use crate::process_death;
use crate::working_set::{SurfaceOp, SurfaceRevision};
use chrono::Utc;
#[cfg(any(test, feature = "test-hooks"))]
use rusqlite::TransactionBehavior;
use rusqlite::{Connection, params};
use rustx_identity::{ConversationId, EventId, MessageId};
use rustx_observation::content::CanonicalContentLocator;
#[cfg(any(test, feature = "test-hooks"))]
use rustx_transcript::message::types::AssistantContentBlock;
use rustx_transcript::message::types::MessageBlock;
use sha2::Sha256;
use std::collections::BTreeSet;
use std::sync::Arc;
#[cfg(any(test, feature = "test-hooks"))]
use std::sync::atomic::Ordering;
#[cfg(any(test, feature = "test-hooks"))]
use {
    super::{journal::validate_canonical_event_for_message, observation_receipt},
    rustx_events::types::{EphemeralObservation, RuntimeEventEnvelope},
    rustx_identity::ToolCallId,
};
use {
    crate::{
        CanonicalMessagePage, DurableConversationHead, LineageSeed, StoreError,
        SurfaceUserMessageBoundary, SurfaceUserMessageBoundaryPage,
        TRANSCRIPT_BOOTSTRAP_PAGE_LIMIT, TranscriptCommitReceipt, TranscriptEntry, TranscriptItem,
        TranscriptPage,
    },
    rustx_transcript::durable::canonical::TranscriptCursor,
};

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
    call: &rustx_identity::ToolCallId,
    through: u64,
) -> Result<Option<crate::canonical::CanonicalToolResultOwner>, StoreError> {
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
        return Err(StoreError::InvalidReference(
            "native Assistant commit is after the recovery fact".into(),
        ));
    }
    Ok(event
        .attempt_id
        .map(|attempt_id| crate::canonical::CanonicalToolResultOwner {
            assistant_message_id: assistant_message_id.clone(),
            attempt_id,
        }))
}

const CODE_MODE_STORE_HEAD: &str = "SELECT id, record->'$.code_mode_store' FROM ledger_entries
    WHERE message_ordinal IS NOT NULL AND json_type(record,'$.code_mode_store') IS NOT NULL
    ORDER BY message_ordinal DESC LIMIT 1";

fn validate_store_commit(
    transaction: &Connection,
    messages: &[MessageBlock],
    update: &crate::CodeModeStoreCommit,
) -> Result<(), StoreError> {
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
        .any(|message| crate::canonical::store_owner(message) == Some(&update.owner))
    {
        return Err(StoreError::InvalidReference(
            "Code Mode store requires its successful canonical Tool result".into(),
        ));
    }
    Ok(())
}

impl Session {
    /// Initialize or verify a session against its committed prefix.
    ///
    /// # Errors
    /// Returns the storage or integrity error before recovery can activate the session.
    pub fn initialize_session(&self) -> Result<(), StoreError> {
        self.initialize_from(None)
    }

    fn initialize_from(&self, supplied: Option<&[MessageBlock]>) -> Result<(), StoreError> {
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
                    return Err(StoreError::InitialHistoryMismatch);
                }
                LineageSeed::replayed(messages.to_vec(), history)?
            } else {
                ledger::validate_surface_revision(tx, revision)?;
                let messages = transcript::load_canonical_through(tx, seq_to_i64(count)?)?;
                if bootstrap.history_digest != initial_history_digest(&messages)? {
                    return Err(StoreError::InitialHistoryMismatch);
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
                return Err(StoreError::InitialHistoryMismatch);
            }
            provenance::verify_seed_membership(tx, &seed)?;
            Ok(None)
        })?;
        if let Some(seed) = fresh {
            self.initialize_lineage_with_editor(seed, None)?;
        }
        Ok(())
    }
}

fn load_seed_provenance(
    connection: &Connection,
    seed: LineageSeed,
) -> Result<LineageSeed, StoreError> {
    let mut inherited = crate::projection::LineageProjections::default();
    let mut after = rustx_model::context::checkpoint::ProjectionActivationId(0);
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
) -> Result<(), StoreError> {
    const SEED: &str =
        "SELECT message_id, CASE WHEN context=2 THEN record->>'$.message' ELSE resolved_message_json END,
                message_ordinal
         FROM temp.fork_messages WHERE message_ordinal<=?1 ORDER BY message_ordinal";
    const TAIL: &str =
        "SELECT message_id, CASE WHEN context=2 THEN record->>'$.message' ELSE resolved_message_json END,
                message_ordinal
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
        return Err(StoreError::InitialHistoryMismatch);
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
                return Err(StoreError::InitialHistoryMismatch);
            }
            if seed {
                hash_seed_message(&mut hash, &message)?;
            }
            if let Some(messages) = supplied {
                let reset = crate::lineage_remap::reset_directory(&message);
                if &messages[ordinal - 1] != reset.as_ref().unwrap_or(&message) {
                    return Err(StoreError::InitialHistoryMismatch);
                }
            }
            seen += 1;
        }
        if seed
            && (seen != seed_len
                || digest.as_deref() != Some(format!("{:x}", hash.finalize()).as_str()))
        {
            return Err(StoreError::InitialHistoryMismatch);
        }
    }
    if seen != count {
        return Err(StoreError::InitialHistoryMismatch);
    }
    Ok(())
}

impl Session {
    /// Read the active branch's committed store, including compacted history.
    pub fn code_mode_store(&self) -> Result<crate::CodeModeStore, StoreError> {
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

    /// Resolve the exact canonical result's committing Assistant/Attempt from
    /// primary canonical and Journal evidence, validating the native result.
    pub fn recovery_tool_result_owner(
        &self,
        message: &MessageId,
        call: &rustx_identity::ToolCallId,
        through: u64,
    ) -> Result<Option<crate::canonical::CanonicalToolResultOwner>, StoreError> {
        let connection = self.lock()?;
        tool_result_owner(&connection, message, call, through)
    }

    /// The greatest timestamp of any ordinary Human message in the whole
    /// Ledger, by its index.
    pub fn latest_human_activity(
        &self,
    ) -> Result<Option<chrono::DateTime<chrono::Utc>>, StoreError> {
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

    /// The newest successful `todo` result in the whole Ledger, by its index.
    pub fn latest_todo_publication(&self) -> Result<Option<MessageBlock>, StoreError> {
        let connection = self.lock()?;
        let row: Option<(String, String)> = connection
            .query_row_cached(
                "SELECT e.message_id,e.resolved_message_json FROM todo_marks tm CROSS JOIN canonical_messages e ON e.message_ordinal=tm.message_ordinal WHERE tm.conversation_id=rustx_conversation_row() ORDER BY tm.message_ordinal DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        row.map(|(stored_id, json)| {
            let message: MessageBlock = crate::sqlite::decode(&json, "Ledger message")?;
            if crate::working_set::message_id_of(&message).as_str() != stored_id
                || !rustx_transcript::tools::todo::is_publication(&message)
            {
                return Err(StoreError::InvalidReference(format!(
                    "Ledger row {stored_id} is not its indexed todo result"
                )));
            }
            Ok(message)
        })
        .transpose()
    }

    /// Native canonical allocation registry. Independent observation domains
    /// never read or populate it.
    pub fn canonical_bodies(&self) -> Arc<crate::working_set::bodies::CanonicalBodies> {
        Arc::clone(&self.conn.bodies)
    }
}
impl crate::SessionReader {
    /// Reads one indexed native Human boundary including timestamp-less messages.
    /// Text is bounded to 4096 bytes at canonical commit, independent of preview.
    pub fn first_human_source(
        &self,
    ) -> Result<Option<crate::canonical::FirstHumanSource>, StoreError> {
        let connection = self.lock()?;
        first_human::read(&connection, &self.conversation_id)
    }

    /// Exact immutable revision that first appended this canonical message.
    /// Compaction and later appends do not change this historical boundary.
    pub fn transcript_tool_headers(
        &self,
        cut: &crate::observation::ObservationReadCut,
        locator: &rustx_observation::content::CanonicalContentLocator,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::NativeToolObservationPage, StoreError> {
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

    pub fn code_mode_children(
        &self,
        cut: &crate::observation::ObservationReadCut,
        locator: &rustx_observation::content::CanonicalContentLocator,
        block: rustx_transcript::message::types::ContentBlockIndex,
        window: std::ops::Range<usize>,
    ) -> Result<crate::observation::code_mode::CodeModeObservation, StoreError> {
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
}
impl Session {
    /// Reads the native initialization marker paired with its immutable bootstrap identity.
    /// An initialized empty or inherited lineage is initialized; this never infers
    /// readiness from current Ledger/Surface emptiness or hydrates bootstrap payloads.
    /// Existing native bootstrap operations retain their complete payload validation.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Storage`] for missing or inconsistent
    /// marker/identity metadata, or a backend read failure.
    pub fn is_initialized(&self) -> Result<bool, StoreError> {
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
    /// Initializes a lineage whose whole canonical history is also its
    /// Surface.
    ///
    /// This is the shape every uncompacted bootstrap has, and it is what a
    /// store opened over a fresh conversation re-supplies on every reopen.
    ///
    /// # Errors
    ///
    /// The errors of [`crate::Session::initialize_lineage`].
    pub fn initialize(&self, messages: &[MessageBlock]) -> Result<(), StoreError> {
        self.initialize_from(Some(messages))
    }
    /// Initializes the durable Ledger and Surface from one immutable
    /// [`LineageSeed`] and establishes its exact immutable bootstrap
    /// identity. Reopening verifies the original identity instead of
    /// inferring it from current rows. The first call atomically commits the
    /// seed and the identity; every later call must re-supply the exact
    /// original canonical history and response provenance. An explicitly empty seed is valid and
    /// remains distinguishable from an uninitialized store. The initialization
    /// transaction deliberately initializes the execution-recovery pointer to
    /// `NULL`; pending unresolved-output carryover never crosses a lineage
    /// boundary.
    ///
    /// The seed's two parts are written to their two durable homes: every
    /// canonical message becomes a Ledger row in the given order, and the
    /// seed's Surface history becomes this lineage's own retained operation
    /// log, replayed from revision 1. A canonical fact the seed's history
    /// retires is therefore inherited exactly as a compaction leaves it in
    /// the source — durable, readable, not model-visible, and still carrying
    /// the operation that retired it, so this lineage's own historical
    /// branch points are the ones its source had.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::InitialHistoryMismatch`] when the
    /// re-supplied canonical history or response provenance differs, and
    /// [`StoreError::Storage`] when the initialization
    /// transaction fails or a canonical Ledger exists without its bootstrap
    /// identity.
    pub fn initialize_lineage(&self, seed: &LineageSeed) -> Result<(), StoreError> {
        self.initialize_lineage_with_editor(seed.clone(), None)
    }

    #[allow(clippy::too_many_lines)]
    pub fn initialize_lineage_with_editor(
        &self,
        seed: LineageSeed,
        editor: Option<ForkEditor>,
    ) -> Result<(), StoreError> {
        // Seed builders validate provenance against immutable messages. History
        // itself is infallible, so uniqueness still belongs at the write boundary.
        let mut identities = std::collections::HashSet::with_capacity(seed.canonical().len());
        for message in seed.canonical() {
            if !identities.insert(message.id()) {
                return Err(StoreError::InvalidReference(format!(
                    "duplicate seeded canonical identity {}",
                    message.id()
                )));
            }
        }
        drop(identities);
        let messages = seed.canonical();
        let occupancy =
            crate::context_resources::inherit(seed.turns(), seed.canonical(), seed.projections());
        let occupancy_json = encode(&occupancy, "bootstrap occupancy")?;
        let history_digest = initial_history_digest(messages)?;
        let occupancy_digest =
            inherited_occupancy_digest(messages.len() as u64, &history_digest, &occupancy_json);
        let store = self.clone();
        self.write_batch(move |transaction| {
            let seed = &seed;
            let messages = seed.canonical();
            if let Some(bootstrap) = read_seed(transaction)? {
                if editor.is_some() {
                    return Err(StoreError::InitialHistoryMismatch);
                }
                verify_occupancy(&bootstrap)?;
                let count = bootstrap.messages;
                let bootstrap_revision = SurfaceRevision::new(count);
                projection::verify_lineage(transaction, seed.projections())?;
                if load_surface_history(transaction, bootstrap_revision)?.iter()
                    .map(|SurfaceOp::Append {message_id}| message_id)
                    .ne(messages.iter().map(MessageBlock::id))
                {
                    return Err(StoreError::InitialHistoryMismatch);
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
                    return Err(StoreError::InitialHistoryMismatch);
                }
                provenance::verify_seed_membership(transaction, seed)?;
            } else {
                if let Some(editor) = editor {
                    content::editor::store(transaction, &editor)?;
                }
                let (existing, revision, seed_start): (bool, u64, u64) = transaction
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM conversation_entries WHERE message_ordinal IS NOT NULL),
                                record->>'$.surface_revision', (SELECT coalesce(max(position),0) FROM conversation_entries)
                         FROM conversations WHERE rowid=rustx_conversation_row()",
                        [],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .map_err(|error| {
                        crate::sqlite::sqlite_error(&error, format!("bootstrap ledger probe: {error}"))
                    })?;
                if existing || revision != 0 {
                    return Err(storage(
                        "canonical Ledger exists without bootstrap identity",
                    ));
                }
                if let Some(job) = seed.addresses().last_job {
                    super::jobs::reserve_through(transaction, job)?;
                }
                if seed.addresses() != &crate::reading::InheritedAddresses::default() {
                    crate::records::documents::create_document_base(
                        transaction, store.conversation_id.as_str(), "inherited_addresses", "root", None,
                        &encode(seed.addresses(), "inherited addresses")?,
                    )?;
                }
                let members = provenance::members(seed)?;
                ledger::seed_copy::copy(transaction, &store.conversation_id, seed, &members)?;
                transaction
                    .execute(
                        "UPDATE conversations SET record=json_set(record,'$.surface_revision',?1,'$.seed',json_object(
                            'messages',?1,'history_digest',?2,'turns',?3,'responses',?4,
                            'occupancy_json',json(?5),'occupancy_digest',?6,'provenance_digest',?7,
                            'transcript',coalesce((SELECT max(position) FROM visible_transcript),0),
                            'projection_count',0,'projection_digest',?8)) WHERE rowid=rustx_conversation_row()",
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
                            ),
                            projection::inherited_count_digest(&history_digest, 0)
                        ],
                    )
                    .map_err(|error| {
                        crate::sqlite::sqlite_error(
                            &error,
                            format!("insert bootstrap identity: {error}"),
                        )
                    })?;
                provenance::persist(transaction, store.conversation_id.as_str(), seed, &members)?;

                projection::install_lineage(transaction, &store.conversation_id, seed.projections(), &history_digest)?;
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
                observation_turn::seed(transaction, seed)?;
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
}
impl crate::SessionReader {
    /// Read immutable lineage-bootstrap response provenance, never execution events.
    pub fn load_inherited_responses(
        &self,
    ) -> Result<Vec<crate::response::CompletedResponseProvenance>, StoreError> {
        let connection = self.lock()?;
        provenance::responses(&connection)
    }
    /// Immutable Context Engine derivative, committed atomically with the selected seed.
    /// No local execution evidence or inherited history is loaded by this lookup.
    pub fn load_inherited_occupancy(
        &self,
    ) -> Result<Option<rustx_transcript::context::occupancy::ContextOccupancy>, StoreError> {
        let connection = self.lock()?;
        read_lineage_occupancy(&connection)
    }
    /// Loads the immutable bootstrap history originally supplied to
    /// [`crate::Session::initialize_lineage`] — its canonical part, which
    /// is the canonical portion of bootstrap identity. Reopening a lineage
    /// must validate against this prefix, not against its later canonical
    /// transcript, and not against the Surface projection the seed also
    /// carried: that projection is durable state the store already holds, so
    /// a reopen does not re-supply Surface operations. `initialize` reconstructs
    /// the immutable Surface prefix and validates inherited provenance and occupancy.
    pub fn load_bootstrap_history(&self) -> Result<Vec<MessageBlock>, StoreError> {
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
    pub(crate) fn orphan_calls(&self) -> Result<Vec<crate::work::PendingCall>, StoreError> {
        tools::pending(&*self.lock()?, false, None)
    }

    #[cfg(any(test, feature = "test-hooks"))]
    /// Canonical physical Tool occurrences still lacking a committed result.
    /// Projection selection cannot settle or reopen these execution obligations.
    /// A probe supplies a row limit. Recovery reads every obligation within the byte budget.
    pub fn unsettled_canonical_tool_calls(
        &self,
        limit: Option<usize>,
    ) -> Result<
        Vec<(
            rustx_transcript::message::types::ToolCallOccurrenceRef,
            ToolCallId,
        )>,
        StoreError,
    > {
        if limit == Some(0) {
            return Err(crate::context_resources::bound(
                "canonical unsettled occurrence read limit",
            ));
        }
        let connection = self.lock()?;
        Ok(tools::pending(&connection, true, limit)?
            .into_iter()
            .map(|call| (call.occurrence, call.id))
            .collect())
    }
    /// Loads the current Surface head and checkpoint metadata without
    /// materializing historical revisions.
    pub fn load_head(&self) -> Result<DurableConversationHead, StoreError> {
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
            let (frontier, checkpoint) = ledger::head_frontier(transaction, Some(&self.conn))?;
            ledger::materialize_head(transaction, &frontier, checkpoint)
        })
    }
    /// Validate the current canonical head without returning its identities.
    /// Recovery uses this when no canonical Tool calls need repair.
    ///
    /// # Errors
    ///
    /// Returns an error if the native head is inconsistent or cannot be read.
    pub fn validate_head(&self) -> Result<SurfaceRevision, StoreError> {
        self.read_transaction(|transaction| ledger::validate_head(transaction, &self.conn))
    }
    /// Prove that every exact Ledger identity is an ordinary human input.
    /// Reads authorship metadata only; content is not part of this projection.
    pub fn messages_are_human_inputs(&self, ids: &[MessageId]) -> Result<bool, StoreError> {
        let connection = self.lock()?;
        let mut query = connection
            .prepare_cached(
                "SELECT json_extract(record, '$.message.id'),
                    message_role = 1
                    AND json_extract(record, '$.message.source') = 'human'
                    AND json_extract(record, '$.message.kind') = 'message'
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
                    StoreError::InvalidReference(format!("message {id} is unavailable"))
                })?;
            if stored_id != id.as_str() {
                return Err(StoreError::InvalidReference(format!(
                    "Ledger row for {id} contains a different message identity"
                )));
            }
            if !human {
                return Ok(false);
            }
        }
        Ok(!ids.is_empty())
    }
    /// Resolves the requested `MessageIds` through keyed Ledger reads.
    pub fn load_messages(&self, ids: &[MessageId]) -> Result<Vec<MessageBlock>, StoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        self.checkpoint_read_counts[0].fetch_add(ids.len(), Ordering::SeqCst);
        let connection = self.lock()?;
        ids.iter().map(|id| load_message(&connection, id)).collect()
    }
    /// Exact native transcript position of a canonical process message.
    pub fn message_transcript_cursor(
        &self,
        message_id: &MessageId,
    ) -> Result<Option<TranscriptCursor>, StoreError> {
        load_transcript_reference(&*self.lock()?, "message", message_id.as_str())
    }
    /// Exact transcript position of a journal-backed terminal control.
    pub fn event_transcript_cursor(
        &self,
        event_id: &EventId,
    ) -> Result<Option<TranscriptCursor>, StoreError> {
        load_transcript_reference(&*self.lock()?, "attempt_terminal", event_id.as_str())
    }
    pub fn message_append_revision_by_locator(
        &self,
        locator: &rustx_observation::content::CanonicalContentLocator,
    ) -> Result<Option<SurfaceRevision>, StoreError> {
        let connection = self.lock()?;
        let position = content::canonical_position(&connection, locator)?;
        Ok(Some(SurfaceRevision::new(position)))
    }
    pub fn message_append_revision(
        &self,
        message_id: &MessageId,
    ) -> Result<Option<SurfaceRevision>, StoreError> {
        let revision: Option<i64> = self
            .lock()?
            .query_row(
                "SELECT message_ordinal FROM ledger_entries WHERE message_id=?1",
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
    /// Reads the retained Surface operations through `through`, in revision
    /// order, exactly as they were committed.
    ///
    /// This is the provenance half of a lineage copy. A Surface snapshot says
    /// which messages are active; this says how they became active, which is
    /// what a later fork or tree of the copy reads when it looks for its own
    /// branch points. See [`LineageSeed`].
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::InvalidReference`] when `through` is
    /// not a retained revision, and [`StoreError::Storage`] on a
    /// backend read failure.
    pub fn load_surface_history(
        &self,
        through: SurfaceRevision,
    ) -> Result<Vec<SurfaceOp>, StoreError> {
        let connection = self.lock()?;
        load_surface_history(&connection, through)
    }
    /// Reconstructs one exact historical Surface revision from immutable
    /// Surface operations.
    pub fn reconstruct_surface(
        &self,
        revision: SurfaceRevision,
    ) -> Result<Vec<MessageId>, StoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        self.checkpoint_read_counts[1].fetch_add(1, Ordering::SeqCst);
        let connection = self.lock()?;
        reconstruct_surface(&connection, revision)
    }
    /// Materializes one exact historical Surface revision from durable
    /// facts. Implementations must not invoke Context Assembly, compaction,
    /// provider code, or any runtime execution while answering this read.
    ///
    /// The default is deliberately expressed in terms of the two primitive
    /// durable reads so backend implementations remain small; `SQLite`
    /// overrides it with one connection-locked read section.
    pub fn load_surface_snapshot(
        &self,
        revision: SurfaceRevision,
    ) -> Result<Vec<MessageBlock>, StoreError> {
        let connection = self.lock()?;
        let ids = reconstruct_surface(&connection, revision)?;
        ids.iter().map(|id| load_message(&connection, id)).collect()
    }
    /// Loads every ordinary inbound user message through one retained Surface
    /// revision together with the exact first revision in which it appears.
    /// The result is ordered by that first appearance and does not materialize
    /// each intermediate Surface snapshot.
    pub fn surface_boundary_header_page(
        &self,
        through: SurfaceRevision,
        offset: u64,
        limit: usize,
    ) -> Result<crate::observation::SurfaceBoundaryHeaderPage, StoreError> {
        let connection = self.lock()?;
        observation::surface_boundaries(&connection, &self.conversation_id, through, offset, limit)
    }
    pub fn surface_boundary_message_id(
        &self,
        boundary_revision: SurfaceRevision,
        locator: &rustx_observation::content::CanonicalContentLocator,
    ) -> Result<MessageId, StoreError> {
        let connection = self.lock()?;
        let position = content::canonical_position(&connection, locator)?;
        let id:Option<String>=connection.query_row("SELECT message_id FROM ledger_entries WHERE complete_input IS NOT NULL AND message_ordinal<=?1 AND message_ordinal=?2",params![seq_to_i64(boundary_revision.get())?,position],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        id.map(MessageId::new).ok_or_else(|| {
            StoreError::InvalidReference("Surface boundary locator/revision mismatch".into())
        })
    }
    pub fn response_boundary_message_id(
        &self,
        revision: SurfaceRevision,
        locator: &CanonicalContentLocator,
    ) -> Result<MessageId, StoreError> {
        let connection = self.lock()?;
        let ordinal = seq_to_i64(revision.get())?;
        let mismatch = || {
            StoreError::InvalidReference("Response locator must be at the selected revision".into())
        };
        let id: String = connection
            .query_row(
                "SELECT message_id FROM ledger_entries WHERE message_ordinal=?1",
                [ordinal],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| crate::sqlite::sqlite_error(&e, e.to_string()))?
            .ok_or_else(mismatch)?;
        match locator {
            CanonicalContentLocator::ByMessageId { message_id } if message_id.as_str() == id => {
                Ok(MessageId::new(id))
            }
            CanonicalContentLocator::ByLedgerPosition { position }
                if *position == revision.get() =>
            {
                Ok(MessageId::new(id))
            }
            _ => Err(mismatch()),
        }
    }

    pub fn load_user_message_boundaries(
        &self,
        through: SurfaceRevision,
    ) -> Result<Vec<SurfaceUserMessageBoundary>, StoreError> {
        let connection = self.lock()?;
        load_user_message_boundaries(&connection, through)
    }
    /// Loads one bounded page of ordinary inbound user-message boundaries.
    ///
    /// The page is ordered by first appearance in the selected retained
    /// Surface history. The offset/limit seam belongs specifically to the
    /// Session tree projection; it is not a general durable pagination API.
    pub fn load_user_message_boundaries_page(
        &self,
        through: SurfaceRevision,
        offset: usize,
        limit: usize,
    ) -> Result<SurfaceUserMessageBoundaryPage, StoreError> {
        let connection = self.lock()?;
        load_user_message_boundaries_page(&connection, through, offset, limit)
    }
}
impl Session {
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn append_canonical(
        &self,
        message: &MessageBlock,
    ) -> Result<TranscriptCommitReceipt, StoreError> {
        let mut receipts = append_canonical_messages(self, std::slice::from_ref(message))?;
        Ok(receipts.remove(0))
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn append_canonical_batch(
        &self,
        messages: &[MessageBlock],
    ) -> Result<Vec<TranscriptCommitReceipt>, StoreError> {
        append_canonical_messages(self, messages)
    }
    /// Commits a canonical message and its committed-message Event Journal
    /// fact in one `SQLite` transaction.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn append_canonical_with_event(
        &self,
        message: &MessageBlock,
        event: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCommitReceipt), StoreError> {
        validate_canonical_event_for_message(message, &event.event)?;
        let store = self.clone();
        let message = message.clone();
        let (persisted, receipt) = self.write_batch(move |transaction| {
            let request = super::observation_trace::producing_request(transaction, &event)?;
            let mut tail = super::journal::read_tail(transaction, &store.conversation_id)?;
            let (transcript_cursor, mut persisted) = crate::sqlite::canonical::ledger::append_with(
                &mut tail,
                transaction,
                &store.conversation_id,
                &message,
                ledger::Origin::Fixture(request.as_deref()),
                |tail, entry| {
                    #[cfg(any(test, feature = "test-hooks"))]
                    if Self::consume(&store.fail_event_remaining) {
                        return Err(storage("fault injected: canonical event journal commit"));
                    }
                    process_death::reach_event("before:canonical", &event.event);
                    tail.batched(
                        &store,
                        transaction,
                        event,
                        super::journal::Append::Message(entry),
                    )
                },
            )?;
            let receipt =
                canonical_observation_receipt(transaction, &store, &tail, transcript_cursor)?;
            persisted.event.observation = observation_receipt::canonical(
                transaction,
                &persisted.event,
                persisted.witness,
                receipt.observation.clone(),
            )
            .map(EphemeralObservation::new);
            Ok((persisted.event, receipt))
        })?;
        process_death::reach_event("after:canonical", &persisted.event);
        Ok((persisted, receipt))
    }
}
impl crate::SessionReader {
    /// Loads the durable canonical Message Ledger in commit order (the
    /// complete crash-recoverable prefix of the Message Ledger).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Storage`] on a backend read failure.
    #[allow(clippy::too_many_lines)]
    pub fn load_canonical(&self) -> Result<Vec<MessageBlock>, StoreError> {
        let connection = self.lock()?;
        load_canonical_rows(&connection)
    }
    /// Reads a bounded Ledger page. A caller can walk history without
    /// retaining the complete Ledger as hot state.
    pub fn load_canonical_page(
        &self,
        after_position: Option<u64>,
        limit: usize,
    ) -> Result<CanonicalMessagePage, StoreError> {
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
            let position_id = crate::working_set::message_id_of(&message);
            let stored_id: String = row
                .get(2)
                .map_err(|error| storage(format!("canonical message id: {error}")))?;
            if position_id.as_str() != stored_id {
                return Err(StoreError::InvalidReference(format!(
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
    /// Capture the durable inspection authorities in one read transaction.
    pub fn load_inspection_seed(&self) -> Result<crate::InspectionSeed, StoreError> {
        self.read_transaction(|transaction| {
            let revision = ledger::validate_head(transaction, &self.conn)?;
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
    /// Materialize the newest bounded page belonging to a captured semantic cut.
    /// Later commits, pending edits/removals and Tool results cannot enter it.
    pub fn load_transcript_snapshot(
        &self,
        cut: &crate::TranscriptSnapshotCut,
    ) -> Result<TranscriptPage, StoreError> {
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
    /// A fork may inherit retired originals even before its first local checkpoint.
    pub fn may_have_retired_messages(
        &self,
        cut: &rustx_model::context::resources::RequestHistoryCut,
    ) -> bool {
        cut.checkpoint_id.is_some() || self.conn.fork.is_some()
    }

    /// Captures a fixed canonical history cut across compaction and forks in one read transaction.
    pub fn capture_history_scope(
        &self,
    ) -> Result<crate::history::ConversationHistoryScope, StoreError> {
        super::history::capture_history_scope(self)
    }
    /// Reads matching canonical messages and chronological neighbors inside the captured scope.
    pub fn read_history_items(
        &self,
        scope: &crate::history::ConversationHistoryScope,
        message_ids: &[MessageId],
        around: usize,
    ) -> Result<Vec<crate::history::CanonicalHistoryRecord>, StoreError> {
        super::history::read_history_items(self, scope, message_ids, around)
    }
    /// Reads an ascending bounded page of canonical messages inside the captured scope.
    pub fn read_history_range(
        &self,
        scope: &crate::history::ConversationHistoryScope,
        from_ordinal: Option<u64>,
        to_ordinal: Option<u64>,
        after_ordinal: Option<u64>,
        limit: usize,
    ) -> Result<crate::history::CanonicalHistoryPage, StoreError> {
        super::history::read_history_range(
            self,
            scope,
            from_ordinal,
            to_ordinal,
            after_ordinal,
            limit,
        )
    }
    /// Reads the last `count` eligible retired canonical originals in ascending chronological order.
    pub fn read_history_tail(
        &self,
        scope: &crate::history::ConversationHistoryScope,
        count: usize,
    ) -> Result<crate::history::CanonicalHistoryTailPage, StoreError> {
        super::history::read_history_tail(self, scope, count)
    }
    /// Resolves authorized canonical ordinals within `scope` without deserializing message payloads.
    pub fn resolve_history_ordinals(
        &self,
        scope: &crate::history::ConversationHistoryScope,
        message_ids: &[MessageId],
    ) -> Result<std::collections::BTreeMap<MessageId, u64>, StoreError> {
        super::history::resolve_history_ordinals(self, scope, message_ids)
    }
    /// Reads one bounded page of the derived durable transcript.
    ///
    /// With no `before` cursor, the newest page is returned. With a cursor,
    /// only rows strictly older than that cursor are eligible. Rows are
    /// returned in chronological order and the next cursor is exclusive, so
    /// appends after a page has been read cannot create duplicates or gaps in
    /// an older-page walk.
    pub fn load_transcript_page(
        &self,
        before: Option<TranscriptCursor>,
        limit: usize,
    ) -> Result<TranscriptPage, StoreError> {
        self.read_transaction(|transaction| load_transcript_page(transaction, before, limit))
    }
}

pub(in crate::sqlite) fn canonical_observation_receipt(
    connection: &crate::sqlite::WriteTx<'_, '_>,
    store: &Session,
    tail: &super::journal::JournalTail,
    written: ledger::WrittenMessage,
) -> Result<TranscriptCommitReceipt, StoreError> {
    let mut receipts = canonical_observation_batch(connection, store, tail, vec![written])?;
    Ok(receipts.remove(0))
}

pub(in crate::sqlite) fn canonical_observation_batch(
    connection: &crate::sqlite::WriteTx<'_, '_>,
    store: &Session,
    tail: &super::journal::JournalTail,
    items: Vec<ledger::WrittenMessage>,
) -> Result<Vec<TranscriptCommitReceipt>, StoreError> {
    let (Some(first), Some(last)) = (items.first(), items.last()) else {
        return Ok(Vec::new());
    };
    if !connection.observed {
        let locations = items.into_iter().map(|item| (item.position, item.cursor));
        return Ok(commit_receipts(locations, None));
    }
    let read_cut = tail.cut(connection, &store.conversation_id)?;
    let first_position = first.position;
    let last_position = last.position;
    let mut source_unavailable = false;
    let mut head = Vec::new();
    let mut tool_results = Vec::new();
    let mut locations = Vec::with_capacity(items.len());
    let mut activity = None;
    let mut first_human = None;
    let mut opening = None;
    let mut todos = None;
    for item in items {
        locations.push((item.position, item.cursor));
        activity = activity.max(item.human_activity_at);
        if item.human && first_human.is_none() {
            first_human = Some(item.position);
        }
        opening = opening.or(item.opening);
        todos = item.todos.or(todos);
        let Some(layout) = item.layout else {
            source_unavailable = true;
            continue;
        };
        let Some(observation::index::PreparedMessage { descriptor, tool }) = layout.prepared else {
            source_unavailable = true;
            continue;
        };
        if let (Some(occurrence), Some(result)) = (item.tool, tool)
            && occurrence.tool_ordinal < 32
        {
            let Some(metadata) = descriptor.content.iter().find_map(|binding| {
                matches!(
                    binding.content_ref.source,
                    rustx_observation::content::ContentSource::CanonicalMessageBlock {
                        component:
                            rustx_observation::content::CanonicalContentComponent::MessageMetadata,
                        ..
                    }
                )
                .then(|| binding.content_ref.as_ref().clone())
            }) else {
                source_unavailable = true;
                continue;
            };
            if tool_results.len() == 32 {
                tool_results.drain(..1);
            }
            tool_results.push(crate::observation::NativeToolResultCommit {
                occurrence,
                result_ledger_position: item.position,
                content_total: result.content_total,
                result_deferred: result.result_deferred,
                result: result.result,
                metadata,
                content: descriptor.content.clone(),
            });
        }
        if item.position <= last_position.saturating_sub(8) {
            continue;
        }
        head.push(descriptor);
    }
    let batch = Arc::new(crate::CanonicalObservationBatch {
        tool_results,
        source_unavailable,
        todos,
        read_cut,
        first_position,
        last_position,
        count: locations.len() as u64,
        head,
        human_activity_at: activity,
        has_opening_user: opening.is_some(),
        first_human_position: first_human,
        opening_preview: opening
            .flatten()
            .as_deref()
            .and_then(crate::preview::render),
    });
    connection.for_view(|view| view.messages(&batch));
    Ok(commit_receipts(locations, Some(&batch)))
}

fn commit_receipts(
    locations: impl IntoIterator<Item = (u64, Option<TranscriptCursor>)>,
    batch: Option<&Arc<crate::CanonicalObservationBatch>>,
) -> Vec<TranscriptCommitReceipt> {
    locations
        .into_iter()
        .enumerate()
        .map(
            |(ordinal, (ledger_position, transcript_cursor))| TranscriptCommitReceipt {
                transcript_cursor,
                ledger_position,
                ordinal: ordinal as u64,
                observation: batch.cloned(),
            },
        )
        .collect()
}

#[derive(Default)]
pub struct CanonicalSourceScalars {
    pub human_activity_at: Option<chrono::DateTime<Utc>>,
    pub has_opening_user: bool,
    pub first_human_position: Option<u64>,
    pub opening_preview: Option<String>,
    pub todos: Option<crate::NativeTodoObservation>,
}

pub const HUMAN_ACTIVITY_SQL: &str = "SELECT activity_max_seconds,activity_max_nanos FROM human_marks INDEXED BY human_marks_activity WHERE conversation_id=rustx_conversation_row() AND activity_max_seconds IS NOT NULL AND message_ordinal<=?1 ORDER BY message_ordinal DESC LIMIT 1";

pub(super) fn complete_canonical_scalars(
    connection: &Connection,
    cut: &crate::observation::ObservationReadCut,
) -> Result<CanonicalSourceScalars, StoreError> {
    let activity: Option<(i64, u32)> = connection
        .query_row_cached(HUMAN_ACTIVITY_SQL, [cut.ledger_through], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let opening: Option<Option<String>> = connection.query_row_cached(
        "SELECT e.input_text FROM human_marks h INDEXED BY human_marks_opening CROSS JOIN entries e INDEXED BY entries_message_ordinal ON e.conversation_id=h.conversation_id AND e.message_ordinal=h.message_ordinal WHERE h.conversation_id=rustx_conversation_row() AND h.complete_input IS NOT NULL AND h.message_ordinal<=?1 ORDER BY h.message_ordinal LIMIT 1",
        [cut.ledger_through], |row| row.get(0),
    ).optional().map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let first_human_position = connection.query_row_cached("SELECT message_ordinal FROM human_marks INDEXED BY human_marks_ordinary WHERE conversation_id=rustx_conversation_row() AND ordinary_human=1 AND message_ordinal<=?1 ORDER BY message_ordinal LIMIT 1",[cut.ledger_through],|row|row.get::<_,u64>(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    Ok(CanonicalSourceScalars {
        human_activity_at: activity
            .map(|(seconds, nanos)| {
                chrono::DateTime::from_timestamp(seconds, nanos)
                    .ok_or_else(|| storage("native human activity timestamp unavailable"))
            })
            .transpose()?,
        has_opening_user: opening.is_some(),
        first_human_position,
        opening_preview: opening
            .flatten()
            .as_deref()
            .and_then(crate::preview::render),
        todos: observation_state::todo_head(connection, 0, cut.ledger_through)?,
    })
}

impl crate::SessionReader {
    /// Read the summary at a selected version, including openings outside the visible window.
    pub fn message_summary(
        &self,
        cut: &crate::observation::ObservationReadCut,
    ) -> Result<CanonicalSourceScalars, StoreError> {
        let connection = self.lock()?;
        observation::validate(&connection, &self.conversation_id, cut)?;
        complete_canonical_scalars(&connection, cut)
    }
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn append_canonical_messages(
    store: &Session,
    messages: &[MessageBlock],
) -> Result<Vec<TranscriptCommitReceipt>, StoreError> {
    if messages.is_empty() {
        return Ok(Vec::new());
    }
    let owner = store.clone();
    let messages = messages.to_vec();
    let receipts = store.write_batch(move |transaction| {
        let mut receipts = Vec::with_capacity(messages.len());
        let mut tail = super::journal::read_tail(transaction, &owner.conversation_id)?;
        for message in &messages {
            receipts.push(crate::sqlite::canonical::ledger::append(
                &mut tail,
                transaction,
                &owner.conversation_id,
                message,
                ledger::Origin::Plain,
            )?);
        }
        transaction.execute_cached(
            "UPDATE conversations SET record=json_set(record,'$.surface_revision',?1,'$.transcript',?2,'$.transcript_count',?3) WHERE id=rustx_conversation_row()",
            params![tail.surface_revision,tail.transcript,tail.transcript_count],
        ).map_err(|error| super::sqlite_error(&error,"append history"))?;
        let receipts = canonical_observation_batch(transaction,&owner,&tail,receipts)?;
        Ok(receipts)
    })?;
    Ok(receipts)
}

pub fn ordinary_user_by_id(connection: &Connection, id: &MessageId) -> Result<bool, StoreError> {
    connection
        .prepare_cached("SELECT complete_input IS NOT NULL FROM ledger_entries WHERE message_id=?1")
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        .query_row([id.as_str()], |row| row.get(0))
        .optional()
        .map(|value| value.unwrap_or(false))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn append_assistant_history_fixture(
    store: &Session,
    history: &[(
        rustx_transcript::message::types::AssistantMessageBlock,
        RuntimeEventEnvelope,
    )],
) -> Result<(), StoreError> {
    let mut connection = store.lock()?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("Assistant history fixture: {error}"))
        })?;
    let mut head = load_head(&transaction)?;
    let mut tail = crate::sqlite::journal::read_tail(&transaction, &store.conversation_id)?;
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
            &crate::sqlite::WriteTx::detached(&transaction),
            &message,
            head.revision,
            &mut tail,
            &store.conversation_id,
            ledger::Origin::Plain,
            |tail, entry| {
                tail.batched(
                    store,
                    &crate::sqlite::WriteTx::detached(&transaction),
                    event.clone(),
                    super::journal::Append::Message(entry),
                )
            },
        )?;
    }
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

pub(super) fn read_seed(connection: &Connection) -> Result<Option<SeedRecord>, StoreError> {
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
) -> Result<Option<rustx_transcript::context::occupancy::ContextOccupancy>, StoreError> {
    if let Some(parent) = super::forks::history(connection)? {
        return Ok(parent.occupancy.clone());
    }
    read_inherited_occupancy(connection)
}

pub fn read_inherited_occupancy(
    connection: &Connection,
) -> Result<Option<rustx_transcript::context::occupancy::ContextOccupancy>, StoreError> {
    let Some(seed) = read_seed(connection)? else {
        return Ok(None);
    };
    verify_occupancy(&seed)
}

fn verify_occupancy(
    seed: &SeedRecord,
) -> Result<Option<rustx_transcript::context::occupancy::ContextOccupancy>, StoreError> {
    let json = seed.occupancy.get();
    if seed.occupancy_digest
        != inherited_occupancy_digest(seed.messages, &seed.history_digest, json)
    {
        return Err(storage("inconsistent immutable bootstrap occupancy"));
    }
    let reading: Option<rustx_transcript::context::occupancy::ContextOccupancy> =
        decode(json, "bootstrap occupancy")?;
    if let Some(reading) = &reading {
        reading
            .validate()
            .map_err(|message| StoreError::InvalidReference(message.into()))?;
    }
    Ok(reading)
}

const BOOTSTRAP_DOMAIN: &[u8] = b"rustx-bootstrap-v2\n";

fn hash_seed_message(hash: &mut Sha256, message: &MessageBlock) -> Result<(), StoreError> {
    let bytes = serde_json::to_vec(message)
        .map_err(|error| storage(format!("serialize bootstrap: {error}")))?;
    hash.update((bytes.len() as u64).to_be_bytes());
    hash.update(bytes);
    Ok(())
}

pub fn initial_history_digest(messages: &[MessageBlock]) -> Result<String, StoreError> {
    let mut hash = Sha256::new_with_prefix(BOOTSTRAP_DOMAIN);
    for message in messages {
        hash_seed_message(&mut hash, message)?;
    }
    Ok(format!("{:x}", hash.finalize()))
}

impl crate::SessionReader {
    /// A point lookup in the native Ledger, without loading the message or Surface.
    pub fn ordinary_human_boundary(
        &self,
        locator: &CanonicalContentLocator,
    ) -> Result<Option<OrdinaryHumanBoundary>, StoreError> {
        let connection = self.lock()?;
        match locator {
            CanonicalContentLocator::ByWorkflowDelivery { .. } => Ok(None),
            CanonicalContentLocator::ByMessageId { message_id } => select_ordinary_human_boundary(
                &connection,
                "SELECT message_id,message_ordinal FROM ledger_entries
                 WHERE message_id=?1 AND ordinary_human=1",
                [message_id.as_str()],
            ),
            CanonicalContentLocator::ByLedgerPosition { position } => {
                select_ordinary_human_boundary(
                    &connection,
                    "SELECT message_id,message_ordinal FROM ledger_entries
                     WHERE message_ordinal=?1 AND ordinary_human=1",
                    [position],
                )
            }
        }
    }

    /// A before-cut branch inherits a fixed bootstrap prefix. Its replacement is
    /// the first ordinary human prompt committed to the Surface past that prefix.
    pub fn first_local_human_boundary(&self) -> Result<Option<OrdinaryHumanBoundary>, StoreError> {
        let connection = self.lock()?;
        select_ordinary_human_boundary(
            &connection,
            "SELECT e.message_id,h.message_ordinal
             FROM human_marks h INDEXED BY human_marks_ordinary
             CROSS JOIN entries e INDEXED BY entries_message_ordinal
               ON e.conversation_id=h.conversation_id AND e.message_ordinal=h.message_ordinal
             WHERE h.conversation_id=rustx_conversation_row() AND h.ordinary_human=1 AND h.message_ordinal>(SELECT coalesce(record->>'$.parent_ledger',record->>'$.seed.messages') FROM conversations WHERE rowid=rustx_conversation_row() AND json_type(record,'$.seed') IS NOT NULL)
             ORDER BY h.message_ordinal LIMIT 1",
        [],
        )
    }

    pub fn verify_bootstrap_prefix(&self, retained_through: u64) -> Result<(), StoreError> {
        let count = self.lineage_seed_count()?;
        if count != retained_through {
            return Err(storage(
                "native branch seed disagrees with the retained prefix",
            ));
        }
        Ok(())
    }

    /// The committed inherited prefix, with no local Journal facts of its own.
    pub fn lineage_seed_count(&self) -> Result<u64, StoreError> {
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
    ) -> Result<Option<crate::observation::TraceRequestPredecessorHeader>, StoreError> {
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
    ) -> Result<crate::observation::ObservationReadCut, StoreError> {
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
    ) -> Result<crate::observation::ObservationReadCut, StoreError> {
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
}

pub(super) fn historical_prefix_journal(
    connection: &Connection,
    conversation_id: &ConversationId,
    ledger_through: u64,
) -> Result<u64, StoreError> {
    let journal_at = |position| -> Result<Option<u64>, StoreError> {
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
         CROSS JOIN json_each(a.event_json,'$.message_ids') member
         CROSS JOIN entries m INDEXED BY entries_message_id ON m.conversation_id=l.conversation_id
              AND m.message_id=member.value AND m.id<=max(l.id,r.id)
         WHERE l.message_ordinal=?1 AND r.message_ordinal=?1+1 AND r.conversation_id=l.conversation_id
           AND r.header_journal=l.header_journal AND a.kind_code=1))";

pub(super) fn whole_ledger_prefix(
    connection: &Connection,
    through: u64,
) -> Result<u64, StoreError> {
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
) -> Result<crate::observation::ObservationReadCut, StoreError> {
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
    let transcript_total = super::forks::transcript_rank(connection, transcript, ledger_through)?;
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

const MESSAGE_ATTEMPT_SQL: &str = concat!(
    "SELECT r.wire_sequence, CASE WHEN e.attempt_id IS NOT NULL THEN e.attempt_id WHEN e.attempt_num IS NOT NULL THEN coalesce(e.wire_conversation_id,rustx_conversation()) || '-attempt-' || e.attempt_num END FROM (",
    "SELECT wire_sequence FROM event_refs WHERE conversation_id=rustx_conversation_row() AND scope_kind=2 AND ref_key=?1 AND kind_code=", journal_key!(assistant_message_committed), " ",
    "UNION ALL SELECT wire_sequence FROM event_refs WHERE conversation_id=rustx_conversation_row() AND scope_kind=2 AND ref_key=?1 AND kind_code=", journal_key!(context_contribution_emitted), " ",
    "UNION ALL SELECT wire_sequence FROM event_refs WHERE conversation_id=rustx_conversation_row() AND scope_kind=2 AND ref_key=?1 AND kind_code=", journal_key!(tool_message_committed), " ",
    "UNION ALL SELECT wire_sequence FROM event_refs WHERE conversation_id=rustx_conversation_row() AND scope_kind=2 AND ref_key=?1 AND kind_code=", journal_key!(background_terminal_published), " ",
    "UNION ALL SELECT wire_sequence FROM event_refs WHERE conversation_id=rustx_conversation_row() AND scope_kind=2 AND ref_key=?1 AND kind_code=", journal_key!(subagent_terminal_published),
    ") r CROSS JOIN entries e INDEXED BY entries_wire ON e.conversation_id=rustx_conversation_row() AND e.wire_sequence=r.wire_sequence ",
    "WHERE coalesce(e.wire_conversation_id,rustx_conversation())=?2 AND (e.attempt_num IS NOT NULL OR e.attempt_id IS NOT NULL) ORDER BY r.wire_sequence ASC LIMIT 1"
);

const ATTEMPT_FIRST_SQL: &str = "SELECT MIN(seq) FROM (
    SELECT MIN(wire_sequence) AS seq FROM entries INDEXED BY entries_attempt_seq
    WHERE conversation_id=rustx_conversation_row() AND attempt_num=rustx_attempt_num(?1) AND wire_sequence IS NOT NULL
    UNION ALL
    SELECT MIN(wire_sequence) AS seq FROM event_refs
    WHERE conversation_id=rustx_conversation_row() AND scope_kind=16 AND ref_key=?1
)";

const ATTEMPT_END_SQL: &str = concat!(
    "SELECT MAX(seq) FROM (
    SELECT MAX(wire_sequence) AS seq FROM entries INDEXED BY entries_attempt_seq
    WHERE conversation_id=rustx_conversation_row() AND attempt_num=rustx_attempt_num(?1) AND wire_sequence IS NOT NULL AND kind_code BETWEEN ",
    journal_key!(attempt_completed),
    " AND ",
    journal_key!(attempt_limit_exceeded),
    " UNION ALL
    SELECT MAX(wire_sequence) AS seq FROM event_refs
    WHERE conversation_id=rustx_conversation_row() AND scope_kind=16 AND ref_key=?1 AND kind_code BETWEEN ",
    journal_key!(attempt_completed),
    " AND ",
    journal_key!(attempt_limit_exceeded),
    ")"
);

struct MessageLineage {
    message: String,
    frontier: u64,
    adopted_attempt: Option<String>,
}

fn message_lineage(
    connection: &Connection,
    ledger_position: u64,
) -> Result<Option<MessageLineage>, StoreError> {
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
                "SELECT kind_code, CASE WHEN attempt_id IS NOT NULL THEN attempt_id WHEN attempt_num IS NOT NULL THEN coalesce(wire_conversation_id,rustx_conversation()) || '-attempt-' || attempt_num END FROM entries INDEXED BY entries_wire WHERE conversation_id=rustx_conversation_row() AND wire_sequence=?1",
                [seq_to_i64(frontier)?],
                |row| {
                    let kind: i64 = row.get(0)?;
                    let attempt: Option<String> = row.get(1)?;
                    Ok((kind == journal_key!(inbound_turn_adopted))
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

pub(super) fn message_attempt(
    connection: &Connection,
    conversation: &ConversationId,
    ledger_position: u64,
) -> Result<Option<String>, StoreError> {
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
) -> Result<Option<u64>, StoreError> {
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
) -> Result<Option<u64>, StoreError> {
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
) -> Result<Option<OrdinaryHumanBoundary>, StoreError> {
    connection
        .query_row_cached(sql, args, |row| {
            let position = row.get(1)?;
            Ok(OrdinaryHumanBoundary {
                message_id: MessageId::new(row.get::<_, String>(0)?),
                position,
                surface_revision: SurfaceRevision::new(position),
            })
        })
        .optional()
        .map_err(|error| super::sqlite_error(&error, format!("ordinary human boundary: {error}")))
}

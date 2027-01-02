//! Message Ledger and Surface appends and replay inside the caller's transaction.

pub(super) mod seed_copy;

use crate::projection::CheckpointOriginals;
use crate::sqlite::history::{LedgerSegment, load_ledger_segments};
use crate::sqlite::inbox::pending_message_exists;
use crate::sqlite::journal::JournalTail;
use crate::sqlite::statements::FixedStatements;
use crate::sqlite::{
    decode, encode, map_insert_error, nonnegative, observation, observation_state, projection,
    seq_to_i64, storage,
};
use crate::working_set::{SurfaceOp, SurfaceRevision};
use rusqlite::OptionalExtension;
use rusqlite::{Connection, Transaction, params};
use rustx_events::types::RuntimeEventEnvelope;
use rustx_identity::{AttemptId, MessageId, ToolCallId, ToolId, TurnId};
use rustx_transcript::message::types::{InboundKind, MessageBlock, UserSource};
use std::collections::BTreeSet;
use std::sync::Arc;
use {
    crate::{DurableConversationHead, StoreError},
    rustx_transcript::durable::canonical::TranscriptCursor,
};

pub(in crate::sqlite) struct Ledger {
    pub ordinal: i64,
    segments: Vec<LedgerSegment>,
}

fn surface_and_ledger(
    connection: &Connection,
    cache: Option<&crate::sqlite::ConnectionOwner>,
) -> Result<(i64, Ledger), StoreError> {
    let (revision, local): (i64, Option<i64>) = connection
        .query_row_cached(
            "SELECT c.record->>'$.surface_revision',
                    CASE WHEN c.parent_id IS NULL THEN coalesce(e.message_ordinal,0) END
             FROM main.conversations c LEFT JOIN main.entries e INDEXED BY entries_message_ordinal
               ON e.conversation_id=c.id AND e.message_ordinal IS NOT NULL
             WHERE c.id=rustx_conversation_row()
             ORDER BY e.message_ordinal DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("load Surface head: {error}"))
        })?;
    let ledger = if let Some(ordinal) = local {
        Ledger {
            ordinal,
            segments: Vec::new(),
        }
    } else {
        let segments = match cache {
            Some(cache) => cache.ledger_segments(connection)?,
            None => load_ledger_segments(connection, None)?,
        };
        let ordinal = seq_to_i64(
            segments
                .iter()
                .map(|segment| segment.ordinal)
                .max()
                .unwrap_or_default(),
        )?;
        Ledger { ordinal, segments }
    };
    Ok((revision, ledger))
}

pub(in crate::sqlite) fn head_frontier(
    connection: &Connection,
    cache: Option<&crate::sqlite::ConnectionOwner>,
) -> Result<(Ledger, Option<Arc<CheckpointOriginals>>), StoreError> {
    let (revision, ledger) = surface_and_ledger(connection, cache)?;
    if revision != ledger.ordinal {
        return Err(StoreError::InvalidReference(
            "canonical frontier metadata is missing or inconsistent".into(),
        ));
    }
    let checkpoint = projection::history_originals(connection, None, cache)?;
    let base = checkpoint
        .as_ref()
        .map_or(0, |checkpoint| checkpoint.base_frontier);
    if base > nonnegative(ledger.ordinal, "canonical frontier")? {
        return Err(StoreError::InvalidReference(
            "checkpoint base exceeds canonical frontier".into(),
        ));
    }
    Ok((ledger, checkpoint))
}

pub fn load_head(connection: &Connection) -> Result<DurableConversationHead, StoreError> {
    let (ledger, checkpoint) = head_frontier(connection, None)?;
    materialize_head(connection, &ledger, checkpoint)
}

fn visit_suffix(
    connection: &Connection,
    mut after: i64,
    ledger: &Ledger,
    mut visit: impl FnMut(&str) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    if after >= ledger.ordinal {
        return Ok(());
    }
    let mut statement = connection
        .prepare_cached(
            "SELECT message_ordinal, CASE WHEN octet_length(message_id)<=4096 THEN message_id END
         FROM main.entries INDEXED BY entries_message_ordinal
         WHERE conversation_id=coalesce(?1,rustx_conversation_row()) AND id<=?2 AND message_ordinal>?3 AND message_ordinal<=?4
         ORDER BY message_ordinal",
        )
        .map_err(|e| storage(e.to_string()))?;
    let mut scan = |row: Option<i64>, entry: i64, through: i64| -> Result<(), StoreError> {
        if through <= after {
            return Ok(());
        }
        let mut rows = statement
            .query(params![row, entry, after, through])
            .map_err(|e| storage(e.to_string()))?;
        while let Some(row) = rows.next().map_err(|e| storage(e.to_string()))? {
            after = row.get(0).map_err(|e| storage(e.to_string()))?;
            let value = row.get_ref(1).map_err(|e| storage(e.to_string()))?;
            if value == rusqlite::types::ValueRef::Null {
                return Err(crate::context_resources::bound(
                    "canonical identity record exceeds bound",
                ));
            }
            visit(value.as_str().map_err(|e| storage(e.to_string()))?)?;
        }
        Ok(())
    };
    if ledger.segments.is_empty() {
        scan(None, i64::MAX, ledger.ordinal)?;
    } else {
        for segment in &ledger.segments {
            scan(
                Some(segment.row),
                seq_to_i64(segment.lineage.entry_through)?,
                seq_to_i64(segment.ordinal)?,
            )?;
        }
    }
    if after != ledger.ordinal {
        return Err(StoreError::InvalidReference(
            "missing canonical frontier".into(),
        ));
    }
    Ok(())
}

pub(super) fn visit_active(
    connection: &Connection,
    ledger: &Ledger,
    checkpoint: Option<&CheckpointOriginals>,
    mut visit: impl FnMut(&str) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    let mut base = 0;
    if let Some(checkpoint) = checkpoint {
        base = seq_to_i64(checkpoint.base_frontier)?;
        for id in &checkpoint.ids {
            if !ledger_message_exists(connection, id)? {
                return Err(StoreError::InvalidReference(
                    "missing checkpoint Original dependency".into(),
                ));
            }
            visit(id.as_str())?;
        }
    }
    visit_suffix(connection, base, ledger, visit)
}

pub(in crate::sqlite) fn active_owner(
    connection: &Connection,
    owner: &MessageId,
) -> Result<bool, StoreError> {
    let (ledger, checkpoint) = head_frontier(connection, None)?;
    let mut base = 0;
    if let Some(checkpoint) = checkpoint {
        if checkpoint.ids.contains(owner) {
            return ledger_message_exists(connection, owner);
        }
        base = seq_to_i64(checkpoint.base_frontier)?;
    }
    connection.query_row_cached("SELECT EXISTS(SELECT 1 FROM ledger_entries WHERE message_id=?1 AND message_ordinal>?2 AND message_ordinal<=?3)", params![owner.as_str(), base, ledger.ordinal], |row| row.get(0)).map_err(|error| storage(error.to_string()))
}

pub(in crate::sqlite) fn validate_checkpoint_head(
    connection: &Connection,
    ledger: &Ledger,
    checkpoint: &CheckpointOriginals,
) -> Result<(), StoreError> {
    visit_active(connection, ledger, Some(checkpoint), |_| Ok(()))
}

pub(super) fn materialize_head(
    connection: &Connection,
    ledger: &Ledger,
    checkpoint: Option<Arc<CheckpointOriginals>>,
) -> Result<DurableConversationHead, StoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    HEAD_MATERIALIZATIONS.with(|count| count.set(count.get() + 1));
    let mut ids = Vec::new();
    let mut seen = BTreeSet::new();
    let mut remaining = crate::context_resources::ResourceLimits::default().total_bytes;
    visit_active(connection, ledger, checkpoint.as_deref(), |value| {
        let id = MessageId::new(value);
        if seen.insert(id.clone()) {
            remaining = remaining
                .checked_sub(2 * (value.len() + std::mem::size_of::<MessageId>()))
                .ok_or_else(|| {
                    crate::context_resources::bound(
                        "canonical identity materialization exceeds byte budget",
                    )
                })?;
            ids.push(id);
        }
        Ok(())
    })?;
    Ok(DurableConversationHead {
        revision: SurfaceRevision::new(nonnegative(ledger.ordinal, "canonical frontier")?),
        compaction_generation: checkpoint.map_or(0, |checkpoint| checkpoint.generation),
        active_message_ids: ids,
    })
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static HEAD_MATERIALIZATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(any(test, feature = "test-hooks"))]
pub fn take_head_materializations() -> usize {
    HEAD_MATERIALIZATIONS.with(|count| count.replace(0))
}

/// Read-only validation of the same head an append would use.
pub(super) fn validate_head(
    connection: &Connection,
    cache: &crate::sqlite::ConnectionOwner,
) -> Result<SurfaceRevision, StoreError> {
    let (ledger, checkpoint) = head_frontier(connection, Some(cache))?;
    if let Some(checkpoint) = checkpoint {
        validate_checkpoint_head(connection, &ledger, &checkpoint)?;
    }
    Ok(SurfaceRevision::new(nonnegative(
        ledger.ordinal,
        "canonical frontier",
    )?))
}

/// Resolves the latest canonical occurrence of a provider call alias in its turn.
pub fn canonical_generation_owner(
    transaction: &Transaction<'_>,
    call_id: &ToolCallId,
    attempt_id: &AttemptId,
    turn_id: &TurnId,
) -> Result<Option<MessageId>, StoreError> {
    super::tools::scoped_call(
        transaction,
        attempt_id,
        call_id,
        i64::MAX as u64,
        i64::MAX as u64,
        Some(turn_id),
    )
    .map(|call| call.map(|(message, _, _)| message))
}

pub fn validate_tool_dependency(
    transaction: &Transaction<'_>,
    history: Option<&crate::sqlite::ConnectionOwner>,
    call_id: &ToolCallId,
    envelope: &RuntimeEventEnvelope,
    expected: Option<&ToolId>,
    detached: bool,
) -> Result<(), StoreError> {
    let owner = match (&envelope.attempt_id, &envelope.turn_id) {
        (Some(attempt), Some(turn)) => {
            match canonical_generation_owner(transaction, call_id, attempt, turn)? {
                Some(owner) => canonical_message_tool_id(transaction, &owner, call_id)?,
                None => seeded_surface_tool_id(transaction, call_id, history)?,
            }
        }
        _ => canonical_surface_tool_id(transaction, call_id, history)?,
    };
    let dependency = crate::sqlite::journal::runtime_event_dependency_name(&envelope.event);
    match (owner, expected) {
        (Some(tool), Some(expected)) if &tool != expected => {
            Err(StoreError::PublicationViolation(format!(
                "{dependency} for tool call {call_id} uses tool id {expected}, but the canonical Assistant owner freezes {tool}"
            )))
        }
        (None, _) if !detached => Err(StoreError::PublicationViolation(format!(
            "{dependency} for tool call {call_id} has no canonical Assistant owner"
        ))),
        _ => Ok(()),
    }
}

fn seeded_surface_tool_id(
    transaction: &Transaction<'_>,
    call_id: &ToolCallId,
    history: Option<&crate::sqlite::ConnectionOwner>,
) -> Result<Option<ToolId>, StoreError> {
    let exists = transaction.query_row_cached(
        concat!(
            "SELECT EXISTS(SELECT 1 FROM tool_owners o
             WHERE o.conversation_id=rustx_conversation_row() AND o.call_id=?1
             AND NOT EXISTS(SELECT 1 FROM event_refs r
               WHERE r.conversation_id=o.conversation_id AND r.scope_kind=2 AND r.ref_key=o.message_id
                 AND r.kind_code=", journal_key!(assistant_message_committed), "))"
        ),
        [call_id.as_str()],
        |row| row.get(0),
    ).map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    if exists {
        canonical_surface_tool_id(transaction, call_id, history)
    } else {
        Ok(None)
    }
}

pub fn canonical_surface_tool_id(
    transaction: &Transaction<'_>,
    call_id: &ToolCallId,
    history: Option<&crate::sqlite::ConnectionOwner>,
) -> Result<Option<ToolId>, StoreError> {
    let (ledger, checkpoint) = head_frontier(transaction, history)?;
    let base = checkpoint
        .as_ref()
        .map_or(0, |checkpoint| checkpoint.base_frontier);
    for id in checkpoint.iter().flat_map(|c| &c.ids) {
        if let Some(tool) = canonical_message_tool_id(transaction, id, call_id)? {
            return Ok(Some(tool));
        }
    }
    let owner: Option<String> = transaction
        .query_row_cached(
            CANONICAL_SURFACE_TOOL_SQL,
            params![call_id.as_str(), base, ledger.ordinal],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    owner
        .map(|owner| canonical_message_tool_id(transaction, &MessageId::new(owner), call_id))
        .transpose()
        .map(Option::flatten)
}

pub const CANONICAL_SURFACE_TOOL_SQL: &str =
    "SELECT o.message_id FROM tool_owners o
     WHERE o.conversation_id=rustx_conversation_row() AND o.call_id=?1
       AND o.message_ordinal>?2 AND o.message_ordinal<=?3
     ORDER BY o.message_ordinal LIMIT 1";

fn canonical_message_tool_id(
    transaction: &Transaction<'_>,
    message_id: &MessageId,
    call_id: &ToolCallId,
) -> Result<Option<ToolId>, StoreError> {
    let message = load_message_tx(transaction, message_id)?;
    Ok(match message {
        MessageBlock::Assistant(assistant) => super::tools::calls(&assistant)
            .find(|(_, call)| call.id == *call_id)
            .map(|(_, call)| call.tool_id.clone()),
        _ => None,
    })
}

#[derive(Debug)]
pub(in crate::sqlite) struct WrittenMessage {
    pub tool: Option<rustx_events::types::ToolObservationOccurrence>,
    pub cursor: Option<TranscriptCursor>,
    pub position: u64,
    pub layout: Option<observation::index::MessageLayout>,
    pub human_activity_at: Option<chrono::DateTime<chrono::Utc>>,
    #[expect(
        clippy::option_option,
        reason = "The first user message wins even when it has no preview"
    )]
    pub opening: Option<Option<String>>,
    pub human: bool,
    pub todos: Option<crate::NativeTodoObservation>,
}

#[derive(Clone, Copy)]
pub(in crate::sqlite) enum Origin<'a> {
    #[cfg(any(test, feature = "test-hooks"))]
    Plain,
    Inbound(&'a crate::PendingInboundItem),
    Context {
        events: usize,
    },
    Generation {
        request: &'a rustx_identity::RequestId,
        arguments: &'a std::collections::BTreeMap<u32, String>,
    },
    #[cfg(any(test, feature = "test-hooks"))]
    Fixture(Option<&'a str>),
    Tool {
        owner: Option<&'a super::tools::BoundTool>,
        following: usize,
        store: Option<&'a crate::CodeModeStore>,
    },
}

pub(in crate::sqlite) fn append(
    tail: &mut JournalTail,
    transaction: &crate::sqlite::WriteTx<'_, '_>,
    scope: &rustx_identity::ConversationId,
    message: &MessageBlock,
    origin: Origin<'_>,
) -> Result<WrittenMessage, StoreError> {
    append_with(tail, transaction, scope, message, origin, |tail, entry| {
        entry.insert(transaction, tail)?;
        tail.next_position += 1;
        tail.display(entry.transcript);
        Ok(())
    })
    .map(|(written, ())| written)
}

pub(in crate::sqlite) fn append_with<T>(
    tail: &mut JournalTail,
    transaction: &crate::sqlite::WriteTx<'_, '_>,
    scope: &rustx_identity::ConversationId,
    message: &MessageBlock,
    origin: Origin<'_>,
    insert: impl FnOnce(&mut JournalTail, &PendingMessage<'_>) -> Result<T, StoreError>,
) -> Result<(WrittenMessage, T), StoreError> {
    let revision = SurfaceRevision::new(tail.surface_revision).next();
    append_message_entry(transaction, message, revision, tail, scope, origin, insert)
}

pub(in crate::sqlite) fn strip_message_result(record: &str) -> Result<String, StoreError> {
    let mut value: serde_json::Value =
        serde_json::from_str(record).map_err(|e| storage(e.to_string()))?;
    if let Some(msg) = value.get_mut("message").and_then(serde_json::Value::as_object_mut) {
        msg.remove("result");
    }
    serde_json::to_string(&value).map_err(|e| storage(e.to_string()))
}

fn human_activity_max(
    connection: &Connection,
    position: i64,
    time: chrono::DateTime<chrono::Utc>,
) -> Result<(i64, u32), StoreError> {
    let previous: Option<(i64, u32)> = connection
        .query_row_cached(super::HUMAN_ACTIVITY_SQL, [position], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let current = (time.timestamp(), time.timestamp_subsec_nanos());
    Ok(previous.unwrap_or(current).max(current))
}

#[derive(serde::Serialize)]
struct MessageRecord<'a, T> {
    id: &'a MessageId,
    message_ordinal: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    inherited_adoption: Option<usize>,
    message: &'a MessageBlock,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_result: Option<&'a super::tools::ExecutionResultReference>,
    #[serde(skip_serializing_if = "Option::is_none")]
    child_report: Option<&'a rustx_events::runtime::subagent::ChildReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code_mode_store: Option<&'a std::collections::BTreeMap<String, serde_json::Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    producing_request_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    raw_tool_arguments: Option<&'a std::collections::BTreeMap<u32, T>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    inherited: Option<&'a crate::sqlite::provenance::Member<'a>>,
}

pub struct PendingMessage<'a> {
    pub(in crate::sqlite) tool: Option<rustx_events::types::ToolObservationOccurrence>,
    origin: Origin<'a>,
    pub(in crate::sqlite) layout: Option<observation::index::MessageLayout>,
    pub release_offset: usize,
    pub message: &'a MessageBlock,
    pub ordinal: u64,
    pub context: u8,
    pub transcript: Option<TranscriptCursor>,
    tool_result: Option<super::tools::ExecutionResultReference>,
    activity_max: Option<(i64, u32)>,
    input_text: Option<String>,
    ordinary_human: bool,
    complete_input: Option<bool>,
}

impl PendingMessage<'_> {
    #[cfg(any(test, feature = "test-hooks"))]
    pub(in crate::sqlite) fn has_calls(&self) -> bool {
        matches!(self.message, MessageBlock::Assistant(a) if super::tools::calls(a).next().is_some())
    }

    pub(in crate::sqlite) fn bound_tool(&self) -> bool {
        matches!(self.origin, Origin::Tool { owner: Some(_), .. })
    }

    pub fn references_tool_result(&self) -> bool {
        self.tool_result.is_some()
    }

    pub(in crate::sqlite) fn tool_result_position(&self) -> Option<i64> {
        self.tool_result
            .as_ref()
            .and_then(|value| i64::try_from(value.position).ok())
    }

    pub(in crate::sqlite) fn producing_request_id(&self) -> Option<&str> {
        match self.origin {
            Origin::Generation { request, .. } => Some(request.as_str()),
            #[cfg(any(test, feature = "test-hooks"))]
            Origin::Fixture(request) => request,
            _ => None,
        }
    }

    pub(in crate::sqlite) fn has_code_mode_store(&self) -> bool {
        matches!(self.origin, Origin::Tool { store: Some(_), .. })
    }

    #[allow(clippy::type_complexity)]
    pub(in crate::sqlite) fn human_fields(
        &self,
    ) -> (bool, Option<bool>, Option<&str>, Option<(i64, u32)>) {
        (
            self.ordinary_human,
            self.complete_input,
            self.input_text.as_deref(),
            self.activity_max,
        )
    }
    pub(in crate::sqlite) fn record(
        &self,
        transaction: &Transaction<'_>,
    ) -> Result<String, StoreError> {
        let (producing_request_id, raw_tool_arguments, code_mode_store) = match self.origin {
            Origin::Generation {
                request, arguments, ..
            } => {
                for (&block, raw) in arguments {
                    crate::sqlite::content::pages::store(
                        transaction,
                        &crate::sqlite::content::pages::raw_key(self.ordinal, block),
                        raw.as_bytes(),
                    )?;
                }
                (Some(request.as_str()), Some(arguments), None)
            }
            Origin::Tool { store, .. } => (None, None, store),
            #[cfg(any(test, feature = "test-hooks"))]
            Origin::Fixture(request) => (request, None, None),
            _ => (None, None, None),
        };
        encode(
            &MessageRecord {
                id: self.message.id(),
                message_ordinal: seq_to_i64(self.ordinal)?,
                inherited_adoption: None,
                message: self.message,
                tool_result: self.tool_result.as_ref(),
                child_report: None,
                code_mode_store: code_mode_store.map(|snapshot| &snapshot.values),
                producing_request_id,
                inherited: None,
                raw_tool_arguments: raw_tool_arguments.filter(|arguments| !arguments.is_empty()),
            },
            "canonical entry",
        )
    }

    fn insert(
        &self,
        transaction: &crate::sqlite::WriteTx<'_, '_>,
        tail: &JournalTail,
    ) -> Result<(), StoreError> {
        let committed_at_ms = chrono::Utc::now().timestamp_millis();
        let layout = self.layout.as_ref();
        let record = self.record(transaction)?;
        let record = if self.tool_result.is_some() {
            strip_message_result(&record)?
        } else {
            record
        };
        let todo_pub = rustx_transcript::tools::todo::is_publication(self.message);
        let msg_role = crate::sqlite::event_insert::message_role(self.message);
        transaction
            .execute_cached(
                "INSERT INTO entries(
                    id, context, kind, at,
                    message_ordinal, message_id, message_object, message_role,
                    tool_result_position, producing_request_id,
                    ordinary_human, complete_input, input_text, todo_publication,
                    transcript_kind, transcript_rank, observation_identity_digest,
                    header_json, tool_result_json, header_journal, record
                 ) VALUES (
                    ?1, ?2, 'message', ?3,
                    ?4, ?5, 1, ?6,
                    ?7, ?8,
                    ?9, ?10, ?11, ?12,
                    ?13, ?14, ?15,
                    ?16, ?17, ?18, ?19
                 )",
                params![
                    tail.next_position,
                    self.context,
                    committed_at_ms,
                    self.ordinal,
                    self.message.id().as_str(),
                    msg_role,
                    self.tool_result_position(),
                    self.producing_request_id(),
                    self.ordinary_human,
                    self.complete_input,
                    self.input_text.as_deref(),
                    todo_pub,
                    self.transcript.map(|_| "message"),
                    self.transcript.map(|_| tail.transcript_count + 1),
                    crate::sqlite::observation_membership::identity(self.message.id()).as_slice(),
                    layout.as_ref().map(|l| &l.header),
                    layout.as_ref().and_then(|l| l.result.as_deref()),
                    tail.through + i64::try_from(self.release_offset).expect("release offset fits i64"),
                    record,
                ],
            )
            .map_err(|error| map_insert_error(&error, self.message.id()))?;
        crate::sqlite::event_insert::insert_message_side_tables(
            transaction,
            self,
            tail.next_position,
            self.ordinary_human,
            self.complete_input,
            self.activity_max,
            todo_pub,
        )?;
        transaction.message(self, tail.next_position, committed_at_ms);
        Ok(())
    }
}

#[allow(clippy::too_many_lines)]
pub(super) fn append_message_entry<T>(
    transaction: &crate::sqlite::WriteTx<'_, '_>,
    message: &MessageBlock,
    revision: SurfaceRevision,
    tail: &mut JournalTail,
    scope: &rustx_identity::ConversationId,
    origin: Origin<'_>,
    insert: impl FnOnce(&mut JournalTail, &PendingMessage<'_>) -> Result<T, StoreError>,
) -> Result<(WrittenMessage, T), StoreError> {
    let (adopting, raw, release_offset) = match origin {
        #[cfg(any(test, feature = "test-hooks"))]
        Origin::Plain => (None, None, 0),
        Origin::Inbound(item) => (Some(item), None, 1),
        Origin::Context { events } => (None, None, events),
        Origin::Generation { arguments, .. } => (None, Some(arguments), 0),
        #[cfg(any(test, feature = "test-hooks"))]
        Origin::Fixture(_) => (None, None, 0),
        Origin::Tool { following, .. } => (None, None, following),
    };
    let id = message.id();
    if adopting.map(|item| &item.message_id) != Some(id)
        && ((tail.pending_count > 0 && pending_message_exists(transaction, id)?)
            || (tail.inherited && ledger_message_exists(transaction, id)?))
    {
        return Err(StoreError::DuplicateMessageId(id.clone()));
    }
    let bound = match origin {
        Origin::Tool { owner, .. } => owner,
        _ => None,
    };
    let tool = match bound {
        Some(owner) => Some(owner.occurrence.clone()),
        None => super::tools::validate_message(transaction, message)?,
    };
    let ordinal = seq_to_i64(revision.get())?;
    let user = match message {
        MessageBlock::User(user) if user.kind == InboundKind::Message => Some(user),
        _ => None,
    };
    let ordinary_user = user.is_some();
    let ordinary_human = user.is_some_and(|user| user.source == UserSource::Human);
    let human_activity_at = user
        .filter(|_| ordinary_human)
        .and_then(|user| user.timestamp);
    let (input_text, complete_input) = super::first_human::input_text(user);
    let activity_max = human_activity_at
        .map(|time| human_activity_max(transaction, ordinal, time))
        .transpose()?;
    let tool_result = match (message, bound) {
        (_, Some(owner)) => owner.result.clone(),
        (MessageBlock::Tool(tool), None) => super::tools::completed_result(transaction, tool)?,
        _ => None,
    };
    let context = if matches!(message, MessageBlock::User(user) if matches!(user.kind, InboundKind::Context(_)))
    {
        2
    } else {
        1
    };
    let ordinal = revision.get();
    let transcript_cursor =
        transcript_visible_message(message).then(|| TranscriptCursor::new(tail.next_position));
    let inline = crate::sqlite::content::pages::index_message(transaction, ordinal, message)?;
    let layout = crate::sqlite::optional_display_value(observation::index::prepare_message(
        transaction,
        scope,
        message,
        Some(ordinal),
        transcript_cursor,
        adopting.map(observation::index::Adoption::Live),
        raw.is_none(),
        transaction.observed,
        inline.filter(|_| {
            !matches!(origin, Origin::Tool { store: Some(_), .. })
                && raw.is_none_or(|args| {
                    args.is_empty()
                        || crate::observation::bounded::encoded_len_admitted(
                            args,
                            crate::sqlite::content::pages::INLINE,
                        )
                        .is_some()
                })
        }),
        Some(raw.unwrap_or(&std::collections::BTreeMap::new())),
    ))?;
    let pending = PendingMessage {
        tool,
        origin,
        layout,
        release_offset,
        message,
        ordinal,
        context,
        transcript: transcript_cursor,
        tool_result,
        activity_max,
        input_text,
        ordinary_human,
        complete_input,
    };
    let inserted = insert(tail, &pending)?;
    if bound.is_none()
        && let MessageBlock::Tool(result) = message
    {
        super::tools::finish_import(transaction, &result.occurrence)?;
    }
    #[cfg(any(test, feature = "test-hooks"))]
    if matches!(origin, Origin::Plain | Origin::Fixture(_))
        && let MessageBlock::Assistant(assistant) = message
        && pending.has_calls()
        && !transaction
            .query_row_cached(
                "SELECT coalesce(task->>'$.phase'='tools' AND task->>'$.assistant'=?1,0)
                 FROM conversations WHERE id=rustx_conversation_row()",
                [id.as_str()],
                |row| row.get::<_, bool>(0),
            )
            .map_err(|error| storage(error.to_string()))?
    {
        for (index, _) in super::tools::calls(assistant) {
            let block = u32::try_from(index).map_err(|_| storage("Tool block index overflow"))?;
            super::tools::import_call(transaction, ordinal, id, block)?;
        }
    }
    tail.surface_revision = ordinal;
    let todos = observation_state::todo_value(message)
        .and_then(|value| observation_state::todo_summary(value, ordinal).ok());
    let mut layout = pending.layout;
    if transaction.observed
        && let Some(layout) = layout.as_mut()
        && let Some(prepared) = layout.prepared.as_mut()
        && prepared.descriptor.tool_call_count > 0
    {
        let cut = tail.cut(transaction, scope)?;
        if observation::enrich_proposals(
            transaction,
            &cut,
            &mut prepared.descriptor,
            message,
            raw.unwrap_or(&std::collections::BTreeMap::new()),
        )
        .is_err()
        {
            layout.prepared = None;
        }
    }
    let written = WrittenMessage {
        tool: pending.tool,
        cursor: transcript_cursor,
        position: ordinal,
        layout,
        human_activity_at,
        opening: ordinary_user.then_some(pending.input_text),
        human: ordinary_human,
        todos,
    };
    Ok((written, inserted))
}

/// Whether one canonical message is ordinary user-facing transcript content.
///
/// Context messages remain durable model history but are deliberately absent
/// from the normal transcript. Canonical conversation messages,
/// Assistant generations, and Tool results are visible semantic content.
#[must_use]
pub fn transcript_visible_message(message: &MessageBlock) -> bool {
    !matches!(
        message,
        MessageBlock::User(user)
            if matches!(user.kind, InboundKind::Context(_))
    )
}

pub fn load_transcript_reference(
    connection: &Connection,
    reference_kind: &str,
    reference_id: &str,
) -> Result<Option<TranscriptCursor>, StoreError> {
    let position = match reference_kind {
        "message" => connection.query_row_cached(
            "SELECT position FROM ledger_entries WHERE message_id=?1 AND transcript_kind='message'",
            [reference_id],
            |row| row.get(0),
        ).optional(),
        "inherited_turn" => connection.query_row_cached(
            "SELECT entry_id FROM inherited_turns INDEXED BY inherited_turns_by_provenance
             WHERE conversation_id=rustx_conversation_row() AND provenance_id=?1",
            [reference_id],
            |row| row.get(0),
        ).optional(),
        _ => {
            let Some(sequence) = crate::sqlite::journal::find_event_sequence(connection, reference_id)? else {
                return Ok(None);
            };
            connection.query_row_cached(
                "SELECT position FROM conversation_entries WHERE wire_sequence=?1 AND transcript_kind=?2",
                params![sequence, reference_kind],
                |row| row.get(0),
            ).optional()
        }
    }.map_err(|error| crate::sqlite::sqlite_error(&error, format!("transcript reference lookup: {error}")))?;
    Ok(position.map(TranscriptCursor::new))
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static BODY_LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_body_loads() -> usize {
    BODY_LOADS.with(|count| count.replace(0))
}

/// Both lookups use existing unique Ledger identity and Journal sequence keys.
pub fn load_message(
    connection: &Connection,
    message_id: &MessageId,
) -> Result<MessageBlock, StoreError> {
    load_positioned_message(connection, message_id).map(|(_, message)| message)
}

pub(super) fn load_positioned_message(
    connection: &Connection,
    message_id: &MessageId,
) -> Result<(u64, MessageBlock), StoreError> {
    let (position,json): (u64, String) = connection
        .prepare_cached("SELECT message_ordinal,resolved_message_json FROM canonical_messages WHERE message_id=?1")
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("Ledger lookup prepare: {error}"))
        })?
        .query_row([message_id.as_str()], |row| Ok((row.get(0)?,row.get(1)?)))
        .optional()
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("Ledger message lookup: {error}"))
        })?
        .ok_or_else(|| {
            StoreError::InvalidReference(format!("message {message_id} is unavailable"))
        })?;
    #[cfg(any(test, feature = "test-hooks"))]
    BODY_LOADS.with(|count| count.set(count.get() + 1));
    let message: MessageBlock = decode(&json, "Ledger message")?;
    if crate::working_set::message_id_of(&message) != *message_id {
        return Err(StoreError::InvalidReference(format!(
            "Ledger row for {message_id} contains a different message identity"
        )));
    }
    Ok((position, message))
}

pub fn load_message_tx(
    transaction: &Transaction<'_>,
    message_id: &MessageId,
) -> Result<MessageBlock, StoreError> {
    load_message(transaction, message_id)
}

pub fn reconstruct_surface(
    connection: &Connection,
    revision: SurfaceRevision,
) -> Result<Vec<MessageId>, StoreError> {
    Ok(load_surface_history(connection, revision)?
        .into_iter()
        .map(|SurfaceOp::Append { message_id }| message_id)
        .collect())
}

pub fn surface_append_operation(
    message_id: String,
    ledger_message_id: Option<&str>,
) -> Result<SurfaceOp, StoreError> {
    if ledger_message_id != Some(message_id.as_str()) {
        return Err(StoreError::InvalidReference(format!(
            "Surface operation references missing or mismatched Ledger message {message_id}"
        )));
    }
    Ok(SurfaceOp::Append {
        message_id: MessageId::new(message_id),
    })
}

pub(in crate::sqlite) fn validate_surface_revision(
    connection: &Connection,
    revision: SurfaceRevision,
) -> Result<(), StoreError> {
    validate_surface_head(connection, revision)?;
    let count: u64 = connection
        .query_row_cached(
            "SELECT count(*) FROM ledger_entries WHERE message_ordinal<=?1",
            [seq_to_i64(revision.get())?],
            |row| row.get(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, "count Surface entries"))?;
    if count != revision.get() {
        return Err(StoreError::InvalidReference(format!(
            "Surface revision {revision} has {count} entries"
        )));
    }
    Ok(())
}

fn validate_surface_head(
    connection: &Connection,
    revision: SurfaceRevision,
) -> Result<(), StoreError> {
    let (head_revision, _) = surface_and_ledger(connection, None)?;
    let head_revision = SurfaceRevision::new(nonnegative(head_revision, "Surface revision")?);
    if revision > head_revision {
        return Err(StoreError::InvalidReference(format!(
            "Surface revision {revision} is newer than head {head_revision}"
        )));
    }
    Ok(())
}

/// Reconstructs the logical append history from canonical entry positions.
pub fn load_surface_history(
    connection: &Connection,
    revision: SurfaceRevision,
) -> Result<Vec<SurfaceOp>, StoreError> {
    validate_surface_head(connection, revision)?;
    let mut statement = connection
        .prepare_cached(
            "SELECT message_ordinal, message_id, json_extract(record,'$.message.id')
             FROM ledger_entries WHERE coalesce(wire_conversation_id,rustx_conversation())=rustx_conversation()
             AND message_ordinal<=?1 ORDER BY message_ordinal",
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("read Surface history: {error}"))
        })?;
    let rows = statement
        .query_map([seq_to_i64(revision.get())?], |row| {
            Ok((
                row.get::<_, u64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("read Surface history query: {error}"))
        })?;
    let mut history = Vec::new();
    for row in rows {
        let (position, message_id, ledger_message_id) = row.map_err(|error| {
            StoreError::InvalidReference(format!("invalid Surface entry: {error}"))
        })?;
        if position != history.len() as u64 + 1 {
            return Err(StoreError::InvalidReference(
                "Surface entry positions are not contiguous from revision 1".to_owned(),
            ));
        }
        history.push(surface_append_operation(
            message_id,
            ledger_message_id.as_deref(),
        )?);
    }
    if history.len() as u64 != revision.get() {
        return Err(StoreError::InvalidReference(format!(
            "Surface revision {revision} has a non-contiguous entry history"
        )));
    }
    Ok(history)
}

pub fn ledger_message_exists(
    connection: &Connection,
    message_id: &MessageId,
) -> Result<bool, StoreError> {
    connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM ledger_entries WHERE message_id=?1)")
        .and_then(|mut statement| statement.query_row([message_id.as_str()], |row| row.get(0)))
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("event Ledger reference: {error}"))
        })
}

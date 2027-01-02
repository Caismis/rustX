//! Native-transaction descriptor indexes with bounded physical observation reads.

use super::observation_model_recovery::Recovery;
use crate::sqlite::statements::FixedStatements;
use rusqlite::Transaction;
#[cfg(test)]
pub mod tests;

pub(super) mod canonical_blocks;
pub mod index;
mod store;
use super::{
    Connection, OptionalExtension, StoreError, canonical, nonnegative, params, seq_to_i64, storage,
};
use crate::observation::transcript::ViewTranscriptEntry;
use crate::observation::{
    HEADER_ENCODED_MAX, HEADER_PAGE_MAX, MessageHeader, MessageHeaderPage, ObservationReadCut,
    TranscriptHeader, TranscriptHeaderPage,
};
use rustx_identity::ConversationId;
use rustx_observation::bounded::bounded_bytes;
use rustx_transcript::message::types::{ContextKind, InboundKind, MessageBlock};

pub fn cut(
    connection: &Connection,
    conversation: &ConversationId,
) -> Result<ObservationReadCut, StoreError> {
    Ok(from_read(super::reading::read_cut(
        connection,
        conversation,
    )?))
}

pub(super) fn from_read(
    (read, inherited_through): (crate::reading::ConversationReadCut, u64),
) -> ObservationReadCut {
    ObservationReadCut {
        ledger_through: read.ledger_through,
        transcript_total: read.transcript_total,
        surface_revision: read.surface_revision,
        read,
        inherited_through: rustx_transcript::durable::canonical::TranscriptCursor::new(
            inherited_through,
        ),
    }
}

fn validate_history(
    connection: &Connection,
    conversation: &ConversationId,
    expected: &ObservationReadCut,
) -> Result<(), StoreError> {
    let (actual, _) = validate_actual(connection, conversation, expected)?;
    if !super::reading::matches_entry(connection, &actual.read, &expected.read)? {
        return Err(StoreError::ObservationCutExpired);
    }
    Ok(())
}

fn validate_actual(
    connection: &Connection,
    conversation: &ConversationId,
    expected: &ObservationReadCut,
) -> Result<(ObservationReadCut, super::reading::HeadFacts), StoreError> {
    let (current, head) = super::reading::read_head(connection, conversation)?;
    let actual = from_read(current);
    if expected.read.ledger_through != expected.ledger_through
        || expected.read.surface_revision != expected.surface_revision
        || expected.read.transcript_total != expected.transcript_total
        || !expected.read.reconstructible_immutable_from(&actual.read)
        || expected.inherited_through != actual.inherited_through
    {
        return Err(StoreError::ObservationCutExpired);
    }
    validate_canonical_provenance(connection, expected)?;
    Ok((actual, head))
}

/// Facts from the actual native head, authenticated for one borrowed transaction.
/// This is deliberately not a transferable cut or a connection-wide cache. The
/// consumers are read-only; the guard also rejects an intervening write/upgrade,
/// including a write subsequently rolled back to a savepoint.
pub struct ValidatedCut<'read, 'connection> {
    transaction: &'read Transaction<'connection>,
    expected: &'read ObservationReadCut,
    actual: ObservationReadCut,
    pub(super) head: super::reading::HeadFacts,
    changes: u64,
    states: (rusqlite::TransactionState, rusqlite::TransactionState),
}

pub fn validate(
    connection: &Connection,
    conversation: &ConversationId,
    expected: &ObservationReadCut,
) -> Result<(), StoreError> {
    validate_actual(connection, conversation, expected).map(|_| ())
}
fn validate_canonical_provenance(
    connection: &Connection,
    expected: &ObservationReadCut,
) -> Result<(), StoreError> {
    if expected.ledger_through == 0 {
        return Ok(());
    }
    let local: Option<(Option<u64>, Option<u64>)> = connection.prepare_cached("SELECT CASE WHEN header_json IS NOT NULL THEN header_journal END,CASE WHEN transcript_kind='message' THEN id END FROM entries WHERE conversation_id=rustx_conversation_row() AND message_ordinal=?1").map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?.query_row([expected.ledger_through],|row|Ok((row.get(0)?,row.get(1)?))).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let (journal, transcript) = if let Some(local) = local {
        local
    } else {
        connection
            .query_row_cached(
                "SELECT CASE WHEN header_json IS NOT NULL THEN 0 END,
                        CASE WHEN transcript_kind='message' THEN id END
                 FROM ledger_entries WHERE message_ordinal=?1",
                [expected.ledger_through],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
            .ok_or_else(|| storage("native canonical source position missing"))?
    };
    let journal = journal.ok_or_else(|| storage("native canonical cut provenance unavailable"))?;
    if journal > expected.read.journal
        || transcript.is_some_and(|position| position > expected.read.transcript)
        || expected.ledger_through > expected.surface_revision.get()
    {
        return Err(StoreError::InvalidReference(
            "inconsistent canonical source cut provenance".into(),
        ));
    }
    Ok(())
}
fn kind(message: &MessageBlock) -> (&'static str, &'static str, usize) {
    match message {
        MessageBlock::Assistant(value) => (
            "assistant",
            if value.aborted {
                "aborted_assistant"
            } else {
                "assistant"
            },
            value.content.len(),
        ),
        MessageBlock::Tool(value) => ("tool", "tool", value.result.content.len()),
        MessageBlock::User(value) => {
            let kind = match &value.kind {
                InboundKind::Message
                | InboundKind::Inject
                | InboundKind::Actionable
                | InboundKind::RequiredResult
                | InboundKind::QueuedMessage => "message",
                InboundKind::GoalContinuation(_) => "goal_continuation",
                InboundKind::Context(ContextKind::NativeEnvironment) => {
                    "context/native_environment"
                }
                InboundKind::Context(ContextKind::GoalStatus(_)) => "context/goal_status",
                InboundKind::Context(ContextKind::HookContinuation) => "context/hook_continuation",
                InboundKind::Context(ContextKind::RuntimeToolObservation) => {
                    "context/runtime_tool_observation"
                }
                InboundKind::Context(ContextKind::ExtensionEnvironment) => {
                    "context/extension_environment"
                }
                InboundKind::Context(ContextKind::AgentStatus(_)) => "context/agent_status",
            };
            ("user", kind, value.content.len())
        }
    }
}
fn has_text_preview(message: &MessageBlock) -> bool {
    use rustx_transcript::message::types::{
        AssistantContentBlock as Assistant, UserContentBlock as User,
    };
    match message {
        MessageBlock::User(user)=>user.content.iter().any(|block|matches!(block,User::Text(text) if text.text.split_whitespace().next().is_some())),
        MessageBlock::Assistant(assistant)=>assistant.content.iter().any(|block|match block {Assistant::Text(text)=>text.text.split_whitespace().next().is_some(),Assistant::Refusal(text)=>text.text.split_whitespace().next().is_some(),_=>false}),
        MessageBlock::Tool(_)=>false,
    }
}
pub(super) fn identity(connection: &Connection) -> Result<ConversationId, StoreError> {
    let id: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |row| row.get(0))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    ConversationId::parse(id).map_err(storage)
}
pub(super) fn message_locator(
    message_id: &rustx_identity::MessageId,
    position: u64,
) -> rustx_observation::content::CanonicalContentLocator {
    if message_id.as_str().len() <= 256 {
        rustx_observation::content::CanonicalContentLocator::ByMessageId {
            message_id: message_id.clone(),
        }
    } else {
        rustx_observation::content::CanonicalContentLocator::ByLedgerPosition { position }
    }
}
fn limit(limit: usize) -> Result<usize, StoreError> {
    if limit == 0 || limit > HEADER_PAGE_MAX {
        return Err(StoreError::InvalidReference(
            "observation page limit must be 1..32".into(),
        ));
    }
    Ok(limit)
}
pub(super) fn enrich_proposals(
    connection: &super::WriteTx<'_, '_>,
    cut: &ObservationReadCut,
    header: &mut MessageHeader,
    message: &MessageBlock,
    arguments: &std::collections::BTreeMap<u32, String>,
) -> Result<(), StoreError> {
    let tools = associate_tools(
        connection,
        cut,
        ToolOwner::from_header(header),
        ToolSource::Proposed(message, arguments),
        0,
        32,
    )?;
    let page = enrich_tools(connection, cut, header, tools)?;
    connection.for_view(|view| view.tools(page));
    Ok(())
}

fn page_associations(
    connection: &Connection,
    cut: &ObservationReadCut,
    bytes: &[u8],
    header: &MessageHeader,
    source: Option<ToolSource<'static>>,
) -> Result<ToolAssociations<'static>, StoreError> {
    let owner = ToolOwner::from_header(header);
    #[cfg(any(test, feature = "test-hooks"))]
    let source = source.filter(|_| !DISABLE_TOOL_OWNER_REUSE.with(std::cell::Cell::get));
    if let Some(source) = source {
        return associate_tools(connection, cut, owner, source, 0, 32);
    }
    let locator = header
        .locator
        .as_ref()
        .ok_or_else(|| storage("native Tool descriptor locator unavailable"))?;
    tools_by_locator_at(connection, cut, locator, 0, 32, Some((bytes, &owner)))
}

fn enrich_tools(
    connection: &Connection,
    cut: &ObservationReadCut,
    header: &mut MessageHeader,
    associations: ToolAssociations<'_>,
) -> Result<crate::observation::NativeToolObservationPage, StoreError> {
    let page = super::observation_tools::page_at(
        connection,
        &cut.read.conversation_id,
        cut,
        associations,
        None,
    )?;
    crate::observation::tool::enrich_message(header, &page)
        .map_err(|error| storage(format!("{error:?}")))?;
    Ok(page)
}

// Both the access path and the physical window are part of the read contract.
// Filtering by kind must never make SQLite scan/sort that kind's entire history,
// or walk beyond the requested ledger window when a descriptor is missing.
pub const MESSAGE_HEADERS_SQL: &str = "SELECT header_json, CASE WHEN octet_length(record)<=16384 THEN record END FROM ledger_message_headers WHERE message_ordinal>?1 AND message_ordinal<=?2 ORDER BY message_ordinal";

pub fn messages(
    connection: &Connection,
    conversation: &ConversationId,
    at: &ObservationReadCut,
    offset: Option<u64>,
    requested: usize,
) -> Result<MessageHeaderPage, StoreError> {
    validate(connection, conversation, at)?;
    message_headers(connection, at, offset, requested)
}

fn message_headers(
    connection: &Connection,
    at: &ObservationReadCut,
    offset: Option<u64>,
    requested: usize,
) -> Result<MessageHeaderPage, StoreError> {
    let limit = limit(requested)?;
    let total = at.ledger_through;
    let offset = offset.unwrap_or_else(|| total.saturating_sub(limit as u64));
    if offset > total {
        return Err(StoreError::InvalidReference(
            "message header offset beyond native frontier".into(),
        ));
    }
    let through = offset + (total - offset).min(limit as u64);
    let mut statement = connection
        .prepare_cached(MESSAGE_HEADERS_SQL)
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let rows = statement
        .query_map(params![seq_to_i64(offset)?, seq_to_i64(through)?], |row| {
            Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut headers = Vec::new();
    for row in rows {
        let (bytes, record) = row.map_err(|error| storage(error.to_string()))?;
        if bytes.len() > HEADER_ENCODED_MAX {
            return Err(storage("oversized observation index"));
        }
        let (rendered, source) = index::render(
            connection,
            &bytes,
            &at.read.conversation_id,
            record.as_deref().map(index::InlineBody::Record),
        )?;
        let mut header = rendered.descriptor;
        let expected = offset + headers.len() as u64 + 1;
        if header.ledger_position != Some(expected) {
            return Err(storage("native message descriptor index incomplete"));
        }
        if header.role == "assistant" && header.tool_call_count != 0 {
            let associations = page_associations(connection, at, &bytes, &header, source)?;
            enrich_tools(connection, at, &mut header, associations)?;
        }
        headers.push(header);
    }
    if headers.len() as u64 != (total - offset).min(limit as u64) {
        return Err(storage("native message descriptor index incomplete"));
    }
    let next = offset
        .checked_add(headers.len() as u64)
        .ok_or(StoreError::SequenceExhausted)?;
    if next == offset && offset < total {
        return Err(storage("native message descriptor index incomplete"));
    }
    Ok(MessageHeaderPage {
        cut: at.clone(),
        total,
        offset,
        headers,
        next_offset: (next < total).then_some(next),
    })
}
pub(super) struct PageEvidence {
    pub owners: super::observation_response::PageOwners,
    pub starts: super::observation_tools::code_mode::WindowStarts,
    pub recovery: Recovery,
    pub tools: std::collections::BTreeMap<u64, crate::observation::NativeToolObservationPage>,
}
pub(super) fn transcript_validated(
    validated: &ValidatedCut<'_, '_>,
    requested: usize,
) -> Result<(TranscriptHeaderPage, PageEvidence), StoreError> {
    transcript_at(
        validated.connection()?,
        validated.expected(),
        None,
        requested,
    )
}

#[allow(clippy::too_many_lines)]
fn transcript_at(
    connection: &Connection,
    at: &ObservationReadCut,
    before: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
    requested: usize,
) -> Result<(TranscriptHeaderPage, PageEvidence), StoreError> {
    let limit = limit(requested)?;
    let head = at.read.transcript.saturating_add(1);
    let before = before.map_or(
        head,
        rustx_transcript::durable::canonical::TranscriptCursor::get,
    );
    let rows = canonical::transcript::window::rows(
        connection,
        canonical::transcript::window::HEADERS,
        1..=seq_to_i64(before.min(head))? - 1,
        limit + 1,
        true,
        at.inherited_through.get() > 0 && super::forks::is_fork(connection)?,
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<Vec<u8>>>(2)?,
                row.get::<_, Option<u64>>(3)?,
                row.get::<_, Option<u64>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
            ))
        },
    )?;
    let mut owners = super::observation_response::PageOwners::default();
    let mut headers = Vec::new();
    owners.recovery.newest = before == head;
    let mut starts = std::collections::BTreeMap::new();
    let mut proposals = std::collections::BTreeMap::new();
    let mut more = false;
    for (position, kind, bytes, ledger, journal, record, attempt) in rows {
        if headers.len() == limit {
            more = true;
            break;
        }
        let bytes =
            bytes.ok_or_else(|| storage("native transcript descriptor index incomplete"))?;
        let journal =
            journal.ok_or_else(|| storage("native transcript descriptor proof unavailable"))?;
        if ledger.is_some_and(|position| position > at.ledger_through) || journal > at.read.journal
        {
            return Err(StoreError::InvalidReference(
                "native transcript descriptor exceeds captured source cut".into(),
            ));
        }
        if bytes.len() > HEADER_ENCODED_MAX {
            return Err(storage("oversized observation index"));
        }
        let cursor = rustx_transcript::durable::canonical::TranscriptCursor::new(nonnegative(
            position,
            "transcript header",
        )?);
        let mut proposals_on_row = None;
        let mut header = if kind == "message" {
            let (rendered, source) = index::render(
                connection,
                &bytes,
                &at.read.conversation_id,
                record.as_deref().map(index::InlineBody::Record),
            )?;
            let message = rendered.descriptor;
            if message.ledger_position != ledger {
                return Err(storage(
                    "native transcript descriptor ledger proof mismatch",
                ));
            }
            let id = message
                .identity
                .as_ref()
                .map(|id| id.as_str().to_owned())
                .or_else(|| ledger.map(|pos| format!("ledger:{pos}")))
                .ok_or_else(|| storage("native transcript descriptor identity unavailable"))?;
            if message.role == "assistant" && message.tool_call_count > 0 {
                proposals_on_row =
                    Some(page_associations(connection, at, &bytes, &message, source)?);
            }
            if message.role == "assistant" && cursor > at.inherited_through {
                owners.recovery.anchor(journal, cursor.into());
            }
            owners.message(cursor.get(), &message, attempt);
            transcript_message_header(cursor, kind, id, message)
        } else {
            if matches!(kind.as_str(), "attempt_terminal" | "inherited_turn") {
                if kind == "attempt_terminal" && cursor > at.inherited_through {
                    owners.recovery.anchor(journal, cursor.into());
                }
                owners.terminal(cursor.get(), attempt);
            }
            serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string()))?
        };
        header.cursor = cursor;
        if let Some(display) = &mut header.display {
            display.cursor = cursor.into();
        }
        if let Some(associations) = proposals_on_row {
            let tools = super::observation_tools::page_at(
                connection,
                &at.read.conversation_id,
                at,
                associations,
                Some((cursor.get(), &mut starts)),
            )?;
            enrich_transcript_tools(&mut header, &tools)?;
            if tools
                .headers
                .iter()
                .any(|slot| slot.committed_result.is_none())
            {
                proposals.insert(cursor.get(), tools);
            }
        }
        headers.push(header);
    }
    let next_cursor = more
        .then(|| headers.last().map(|header| header.cursor))
        .flatten();
    headers.reverse();
    Ok((
        TranscriptHeaderPage {
            model_recovery: None,
            cut: at.clone(),
            total: at.transcript_total,
            headers,
            next_cursor,
        },
        PageEvidence {
            owners,
            starts,
            recovery: Recovery::default(),
            tools: proposals,
        },
    ))
}

fn display_page(
    connection: &Connection,
    headers: TranscriptHeaderPage,
    owners: super::observation_response::PageOwners,
    statistics: Option<&super::reading::HeadFacts>,
) -> Result<crate::observation::transcript::ViewTranscriptPage, StoreError> {
    use crate::response_completed::{apply_page_facts, response_page_selections};
    let through = headers.cut.read.journal;
    let mut page = crate::observation::transcript::transcript_header_view(headers);
    let cut = page.source_cut.as_ref().expect("native transcript cut");
    let selections = response_page_selections(&page);
    let mut statistics = statistics
        .map(|head| super::observation_statistics::seed(connection, through, head.lineage));
    let mut recovery = Recovery::default();
    let (items, _) = super::observation_response::read_items(
        connection,
        cut,
        &selections,
        owners,
        statistics.as_mut().and_then(|s| s.as_mut().ok()),
        &mut recovery,
    )?;
    page.model_recovery = recovery.view(cut, 0).map(std::sync::Arc::new);
    let statistics = statistics.transpose()?.map(|mounted| mounted.statistics());
    apply_page_facts(
        &mut page,
        through,
        crate::observation::ResponsePage { items, statistics },
    )?;
    Ok(page)
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn transcript(
    connection: &Connection,
    conversation: &ConversationId,
    at: &ObservationReadCut,
    before: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
    requested: usize,
) -> Result<TranscriptHeaderPage, StoreError> {
    validate(connection, conversation, at)?;
    transcript_at(connection, at, before, requested).map(|(page, _)| page)
}
pub(super) fn enrich_transcript_tools(
    header: &mut TranscriptHeader,
    tools: &crate::observation::NativeToolObservationPage,
) -> Result<(), StoreError> {
    if header.message.is_some() {
        crate::observation::tool::enrich_transcript_header(header, tools)
    } else {
        crate::observation::tool::enrich_loaded_transcript_header(header, tools)
    }
    .map_err(|error| storage(format!("{error:?}")))
}

pub(super) fn transcript_message_header(
    cursor: rustx_transcript::durable::canonical::TranscriptCursor,
    kind: String,
    id: String,
    mut message: MessageHeader,
) -> TranscriptHeader {
    if let Some(display_message) = message.display.take() {
        let mut content = message.content;
        for binding in &mut content {
            let mut path = vec!["display".into(), "item".into(), "message".into()];
            path.extend(binding.path.iter().skip(1).cloned());
            binding.path = path;
        }
        TranscriptHeader {
            tool_calls: Vec::new(),
            cursor,
            reference_kind: kind,
            reference_id: id,
            message: None,
            display: Some(ViewTranscriptEntry {
                input_id: message.input_id,
                inbound: message.inbound,
                cursor: cursor.into(),
                item: crate::observation::transcript::ViewTranscriptItem::Message {
                    message: display_message,
                },
                turn_process: None,
                response_pending: false,
                completed_response: None,
                tool_calls: Vec::new(),
            }),
            content,
            collections: message.collections,
            deferred: message.deferred,
        }
    } else {
        TranscriptHeader {
            tool_calls: Vec::new(),
            cursor,
            reference_kind: kind,
            reference_id: id,
            content: message.content.clone(),
            collections: message.collections.clone(),
            message: Some(message),
            display: None,
            deferred: true,
        }
    }
}

pub fn message(
    connection: &Connection,
    message_id: &rustx_identity::MessageId,
) -> Result<Option<MessageHeader>, StoreError> {
    let row = connection
        .query_row_cached(
            "SELECT header_json,rustx_conversation(),CASE WHEN octet_length(record)<=16384 THEN record END
             FROM ledger_entries WHERE message_id=?1 AND header_json IS NOT NULL",
            [message_id.as_str()],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?)),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    row.map(|(bytes, scope, record)| {
        index::page_message(
            connection,
            &bytes,
            &ConversationId::parse(scope).map_err(storage)?,
            record.as_deref(),
        )
    })
    .transpose()
}

fn block_header(
    fields: &mut crate::sqlite::content::MessageFields<'_>,
    message: &MessageBlock,
    index: usize,
) -> Result<crate::observation::MessageBlockHeader, StoreError> {
    use rustx_observation::content::CanonicalContentComponent::{BlockMetadata, Payload};
    use rustx_observation::content::ContentRepresentation as Rep;
    let (kind, field, value) = canonical_blocks::shape(message, index)
        .ok_or_else(|| storage("canonical block coordinate is absent"))?;
    let block_index = rustx_transcript::message::types::ContentBlockIndex::new(
        u32::try_from(index).map_err(|_| storage("canonical block index exhausted"))?,
    );
    let representations: &[Rep] = match kind {
        "text" | "reasoning" | "refusal" => &[Rep::Utf8Text],
        "tool_call" => &[Rep::RawJsonUtf8, Rep::CanonicalJsonV1],
        "image" | "file" => &[Rep::CanonicalJsonV1, Rep::BinaryBytes],
        _ => &[Rep::CanonicalJsonV1],
    };
    let mut content = Vec::new();
    for &representation in representations {
        if let Some(reference) = fields.descriptor(Payload, block_index.get(), representation)? {
            let mut path = vec!["value".into()];
            if representation == Rep::BinaryBytes {
                path.push("binary".into());
            } else {
                path.extend(field.iter().map(|value| (*value).into()));
            }
            content.push(crate::observation::cut::ContentBinding {
                source_path: None,
                path,
                content_ref: reference.into(),
                deferred: value.is_none() || representation == Rep::BinaryBytes,
            });
        }
    }
    if value.is_none()
        && let Some(reference) =
            fields.descriptor(BlockMetadata, block_index.get(), Rep::CanonicalJsonV1)?
    {
        content.push(crate::observation::cut::ContentBinding {
            source_path: None,
            path: vec!["value".into()],
            content_ref: reference.into(),
            deferred: true,
        });
    }
    let header = crate::observation::MessageBlockHeader {
        block_index,
        kind: kind.into(),
        deferred: value.is_none(),
        value,
        content,
    };
    if rustx_observation::preflight::bounded_fit(&header, HEADER_ENCODED_MAX) != Some(true) {
        return Err(storage(
            "canonical block identity exceeds finite descriptor budget",
        ));
    }
    Ok(header)
}

pub fn blocks(
    connection: &Connection,
    conversation: &ConversationId,
    at: &ObservationReadCut,
    message_id: &rustx_identity::MessageId,
    offset: u64,
    requested: usize,
) -> Result<crate::observation::MessageBlockHeaderPage, StoreError> {
    blocks_by_locator(
        connection,
        conversation,
        at,
        &rustx_observation::content::CanonicalContentLocator::ByMessageId {
            message_id: message_id.clone(),
        },
        offset,
        requested,
    )
}

pub fn blocks_by_locator(
    connection: &Connection,
    conversation: &ConversationId,
    at: &ObservationReadCut,
    locator: &rustx_observation::content::CanonicalContentLocator,
    offset: u64,
    requested: usize,
) -> Result<crate::observation::MessageBlockHeaderPage, StoreError> {
    validate(connection, conversation, at)?;
    let limit = limit(requested)?;
    let position = crate::sqlite::content::canonical_position(connection, locator)?;
    if position > at.ledger_through {
        return Err(StoreError::InvalidReference(
            "canonical block source beyond captured cut".into(),
        ));
    }
    let message = canonical_blocks::load(connection, position)?;
    let count = canonical_blocks::count(&message);
    if offset > count as u64 {
        return Err(StoreError::InvalidReference(
            "canonical block offset beyond captured source".into(),
        ));
    }
    let start = usize::try_from(offset).map_err(|_| StoreError::SequenceExhausted)?;
    let end = count.min(start.saturating_add(limit));
    let locator = message_locator(message.id(), position);
    let mut fields = crate::sqlite::content::MessageFields::from_resolved_position(
        connection,
        conversation,
        &locator,
        position,
    );
    let headers = (start..end)
        .map(|index| block_header(&mut fields, &message, index))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(crate::observation::MessageBlockHeaderPage {
        cut: at.clone(),
        message_id: (message.id().as_str().len() <= 256).then(|| message.id().clone()),
        locator: rustx_observation::content::CanonicalContentLocator::ByLedgerPosition { position },
        total: count as u64,
        offset,
        headers,
        next_offset: (end < count).then_some(end as u64),
    })
}

pub fn latest_events(
    connection: &Connection,
    through: u64,
    kinds: &[String],
    attempt: Option<&rustx_identity::AttemptId>,
    requested: usize,
) -> Result<Vec<crate::observation::ObservationEventHeader>, StoreError> {
    let limit = limit(requested)?;
    if kinds.len() > 16
        || kinds.iter().any(|kind| kind.len() > 128)
        || kinds
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != kinds.len()
    {
        return Err(StoreError::InvalidReference(
            "observation event family budget exceeded".into(),
        ));
    }
    let mut heads = Vec::new();
    for kind in kinds {
        if let Some(header) = latest_event(connection, through, None, kind, attempt)? {
            heads.push(header);
        }
    }
    let mut result = Vec::new();
    while !heads.is_empty() && result.len() < limit {
        let index = heads
            .iter()
            .enumerate()
            .max_by_key(|(_, header)| header.sequence)
            .map(|(index, _)| index)
            .expect("nonempty finite family heads");
        let header = heads.swap_remove(index);
        if result.len() + 1 < limit
            && let Some(next) = latest_event(
                connection,
                through,
                Some(header.sequence),
                &header.event_kind,
                attempt,
            )?
        {
            heads.push(next);
        }
        result.push(header);
    }
    result.reverse();
    Ok(result)
}
fn latest_event(
    connection: &Connection,
    through: u64,
    before: Option<u64>,
    kind: &str,
    attempt: Option<&rustx_identity::AttemptId>,
) -> Result<Option<crate::observation::ObservationEventHeader>, StoreError> {
    let bound = before.map(seq_to_i64).transpose()?.unwrap_or(i64::MAX);
    let conv_key: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let kind_code = super::event_kind_key::code_for_name(kind).unwrap_or(-1);
    let (sql, parameters) = if let Some(attempt) = attempt {
        if let (Some(attempt_num), None) =
            super::event_envelope::parse_attempt_key(conv_key.as_str(), Some(attempt))
        {
            (
                "SELECT wire_sequence FROM entries INDEXED BY entries_attempt_seq \
                 WHERE conversation_id=rustx_conversation_row() AND attempt_num=?1 \
                   AND wire_sequence<=?3 AND wire_sequence<?4 AND kind_code=?2 \
                 ORDER BY wire_sequence DESC LIMIT 1",
                vec![
                    rusqlite::types::Value::Integer(attempt_num),
                    rusqlite::types::Value::Integer(kind_code),
                    rusqlite::types::Value::Integer(seq_to_i64(through)?),
                    rusqlite::types::Value::Integer(bound),
                ],
            )
        } else {
            (
                "SELECT wire_sequence FROM event_refs \
                 WHERE conversation_id=rustx_conversation_row() AND scope_kind=16 AND ref_key=?1 \
                   AND wire_sequence<=?3 AND wire_sequence<?4 AND kind_code=?2 \
                 ORDER BY wire_sequence DESC LIMIT 1",
                vec![
                    rusqlite::types::Value::Text(attempt.to_string()),
                    rusqlite::types::Value::Integer(kind_code),
                    rusqlite::types::Value::Integer(seq_to_i64(through)?),
                    rusqlite::types::Value::Integer(bound),
                ],
            )
        }
    } else {
        (
            "SELECT wire_sequence FROM entries INDEXED BY entries_kind \
             WHERE conversation_id=rustx_conversation_row() AND kind_code=?1 \
               AND wire_sequence<=?2 AND wire_sequence<?3 \
             ORDER BY wire_sequence DESC LIMIT 1",
            vec![
                rusqlite::types::Value::Integer(kind_code),
                rusqlite::types::Value::Integer(seq_to_i64(through)?),
                rusqlite::types::Value::Integer(bound),
            ],
        )
    };
    let sequence = connection
        .query_row(sql, rusqlite::params_from_iter(parameters), |row| {
            row.get::<_, u64>(0)
        })
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    sequence
        .map(|sequence| {
            let witness = super::observation_event::witness(connection, sequence, through)?;
            Ok(crate::observation::ObservationEventHeader {
                sequence,
                event_id: witness
                    .as_ref()
                    .and_then(|witness| witness.event_id.clone()),
                event_kind: kind.into(),
                attempt_id: witness
                    .as_ref()
                    .and_then(|witness| witness.attempt_id.clone()),
                turn_id: witness.as_ref().and_then(|witness| witness.turn_id.clone()),
                owner: witness.as_ref().and_then(|witness| witness.owner),
                auxiliary_call_id: witness
                    .as_ref()
                    .and_then(|witness| witness.auxiliary_call_id.clone()),
                deferred: true,
                witness,
                display: None,
            })
        })
        .transpose()
}

pub fn tools(
    connection: &Connection,
    conversation: &ConversationId,
    at: &ObservationReadCut,
    message_id: &rustx_identity::MessageId,
    offset: u64,
    requested: usize,
) -> Result<crate::observation::ToolAssociationHeaderPage, StoreError> {
    tools_by_locator(
        connection,
        conversation,
        at,
        &rustx_observation::content::CanonicalContentLocator::ByMessageId {
            message_id: message_id.clone(),
        },
        offset,
        requested,
    )
    .map(|tools| tools.page)
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct ToolOwner {
    identity: Option<rustx_identity::MessageId>,
    ledger_position: Option<u64>,
    role: String,
    block_count: u64,
    tool_call_count: u64,
}

impl ToolOwner {
    fn from_header(header: &MessageHeader) -> Self {
        Self {
            identity: header.identity.clone(),
            ledger_position: header.ledger_position,
            role: header.role.clone(),
            block_count: header.block_count,
            tool_call_count: header.tool_call_count,
        }
    }
}

fn tool_owner(
    connection: &Connection,
    at: &ObservationReadCut,
    locator: &rustx_observation::content::CanonicalContentLocator,
    offset: u64,
    known: Option<(&[u8], &ToolOwner)>,
) -> Result<(u64, ToolOwner, MessageBlock), StoreError> {
    use rustx_observation::content::CanonicalContentLocator;
    #[cfg(any(test, feature = "test-hooks"))]
    super::content::record_canonical_lookup();
    macro_rules! by {
        ($key:literal, $value:expr) => {
            connection
                .query_row_cached(
                    concat!(
                        "SELECT message_ordinal,header_json,message_id,record->>'$.message'
                    FROM ledger_entries WHERE ",
                        $key,
                        "=?1 AND message_ordinal<=?2
                    AND (header_journal<=?3 OR conversation_id<>rustx_conversation_row())"
                    ),
                    params![$value, at.ledger_through, at.read.journal],
                    |row| {
                        Ok((
                            row.get::<_, u64>(0)?,
                            row.get::<_, Vec<u8>>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        };
    }
    let (position, bytes, id, body) = match locator {
        CanonicalContentLocator::ByMessageId { message_id } => {
            by!("message_id", message_id.as_str())
        }
        CanonicalContentLocator::ByLedgerPosition { position }
            if *position > 0 && *position <= at.ledger_through =>
        {
            by!("message_ordinal", position)
        }
        _ => None,
    }
    .ok_or_else(super::content::invalid)?;
    if bytes.len() > HEADER_ENCODED_MAX {
        return Err(storage("oversized canonical Tool owner header"));
    }
    #[cfg(any(test, feature = "test-hooks"))]
    let known = if DISABLE_TOOL_OWNER_REUSE.with(std::cell::Cell::get) {
        None
    } else {
        known
    };
    let assistant = if let Some((_, owner)) = known.filter(|(source, _)| *source == bytes) {
        owner.clone()
    } else {
        #[cfg(any(test, feature = "test-hooks"))]
        TOOL_OWNER_DECODE_WORK.with(|work| {
            let (calls, size) = work.get();
            work.set((calls + 1, size + bytes.len()));
        });
        serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string()))?
    };
    if assistant.role != "assistant"
        || assistant.ledger_position != Some(position)
        || offset > assistant.block_count
    {
        return Err(StoreError::InvalidReference(
            "canonical Tool owner outside read cut".into(),
        ));
    }
    Ok((position, assistant, canonical_blocks::decode(&id, &body)?))
}

pub(super) enum ToolSource<'a> {
    Stored(
        Box<MessageBlock>,
        Option<std::collections::BTreeMap<u32, String>>,
    ),
    Proposed(
        &'a MessageBlock,
        &'a std::collections::BTreeMap<u32, String>,
    ),
}

impl ToolSource<'_> {
    fn message(&self) -> &MessageBlock {
        match self {
            Self::Stored(message, _) => message,
            Self::Proposed(message, _) => message,
        }
    }

    pub fn assistant(
        &self,
    ) -> Result<&rustx_transcript::message::types::AssistantMessageBlock, StoreError> {
        match self.message() {
            MessageBlock::Assistant(owner) => Ok(owner),
            _ => Err(storage("canonical Tool owner is not an Assistant")),
        }
    }

    pub fn is_proposal(&self) -> bool {
        matches!(self, Self::Proposed(..))
    }

    pub fn arguments(&self) -> Option<&std::collections::BTreeMap<u32, String>> {
        match self {
            Self::Stored(_, raw) => raw.as_ref(),
            Self::Proposed(_, raw) => Some(raw),
        }
    }
}

pub(super) struct ToolAssociations<'a> {
    pub page: crate::observation::ToolAssociationHeaderPage,
    pub source: ToolSource<'a>,
    pub results: Vec<Option<Result<crate::observation::NativeToolResultHeader, StoreError>>>,
}

struct ObservedResult {
    header: MessageHeader,
    summary: Result<crate::observation::NativeToolResultHeader, StoreError>,
}

fn observed_result(
    connection: &Connection,
    at: &ObservationReadCut,
    owner: &rustx_identity::MessageId,
    block: rustx_transcript::message::types::ContentBlockIndex,
) -> Result<Option<ObservedResult>, StoreError> {
    let sql = if super::forks::is_fork(connection)? {
        super::observation_tools::TOOL_RESULT_FORK_SQL
    } else {
        super::observation_tools::TOOL_RESULT_SQL
    };
    let row = connection
        .query_row_cached(
            sql,
            params![
                owner.as_str(),
                block.get(),
                seq_to_i64(at.ledger_through)?,
                seq_to_i64(at.read.transcript)?,
                seq_to_i64(at.read.journal)?
            ],
            |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, Option<Vec<u8>>>(1)?,
                    index::inline_result(row, 2)?,
                ))
            },
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    row.map(|(bytes, summary, body)| {
        let (prepared, _) = index::render(
            connection,
            &bytes,
            &at.read.conversation_id,
            body.as_deref().map(index::InlineBody::Resolved),
        )?;
        Ok(ObservedResult {
            header: prepared.descriptor,
            summary: super::observation_tools::committed_result(summary, prepared.tool),
        })
    })
    .transpose()
}

fn tools_by_locator_at(
    connection: &Connection,
    at: &ObservationReadCut,
    locator: &rustx_observation::content::CanonicalContentLocator,
    offset: u64,
    requested: usize,
    known: Option<(&[u8], &ToolOwner)>,
) -> Result<ToolAssociations<'static>, StoreError> {
    let limit = limit(requested)?;
    let (_, assistant, message) = tool_owner(connection, at, locator, offset, known)?;
    associate_tools(
        connection,
        at,
        assistant,
        ToolSource::Stored(Box::new(message), None),
        offset,
        limit,
    )
}

fn associate_tools<'a>(
    connection: &Connection,
    at: &ObservationReadCut,
    assistant: ToolOwner,
    source: ToolSource<'a>,
    offset: u64,
    limit: usize,
) -> Result<ToolAssociations<'a>, StoreError> {
    let position = assistant
        .ledger_position
        .ok_or_else(|| storage("Tool ledger position absent"))?;
    let owner = source.assistant()?;
    let message = source.message();
    let mut results = Vec::new();
    let mut headers = Vec::new();
    let mut more = false;
    let mut remaining = 786_432usize - 1024;
    let locator = message_locator(message.id(), position);
    let mut fields = crate::sqlite::content::MessageFields::from_message(
        connection,
        &at.read.conversation_id,
        &locator,
        position,
        message,
        source.arguments(),
    );
    for (index, proposal) in
        canonical::tools::calls(owner).filter(|(index, _)| *index as u64 >= offset)
    {
        if headers.len() == limit {
            more = true;
            break;
        }
        let index = u32::try_from(index).map_err(|_| storage("Tool block index overflow"))?;
        let block = rustx_transcript::message::types::ContentBlockIndex::new(index);
        let call_id = (proposal.id.as_str().len() <= 256).then(|| proposal.id.clone());
        let tool_id = (proposal.tool_id.as_str().len() <= 256).then(|| proposal.tool_id.clone());
        let (result, summary) = match source {
            ToolSource::Proposed(..) => None,
            ToolSource::Stored(..) => observed_result(connection, at, &owner.id, block)?,
        }
        .map_or((None, None), |item| (Some(item.header), Some(item.summary)));
        let call = block_header(&mut fields, message, index as usize)?;
        if call.kind != "tool_call" {
            return Err(storage("canonical Tool call block owner differs"));
        }
        let header = crate::observation::ToolAssociationHeader {
            block_index: block,
            call_id,
            tool_id,
            call,
            result,
        };
        let Some(encoded) = bounded_bytes(&header, remaining) else {
            more = true;
            break;
        };
        remaining -= encoded.len();
        results.push(summary);
        headers.push(header);
    }
    let next_offset = more
        .then(|| {
            headers
                .last()
                .map(|header| u64::from(header.block_index.get()) + 1)
        })
        .flatten();
    if more && headers.is_empty() {
        return Err(storage(
            "canonical Tool descriptor does not fit finite page",
        ));
    }
    let page = crate::observation::ToolAssociationHeaderPage {
        cut: at.clone(),
        message_id: assistant.identity,
        locator: rustx_observation::content::CanonicalContentLocator::ByLedgerPosition { position },
        total: assistant.tool_call_count,
        offset,
        headers,
        next_offset,
    };
    Ok(ToolAssociations {
        page,
        source,
        results,
    })
}

pub(super) fn tools_by_locator(
    connection: &Connection,
    conversation: &ConversationId,
    at: &ObservationReadCut,
    locator: &rustx_observation::content::CanonicalContentLocator,
    offset: u64,
    requested: usize,
) -> Result<ToolAssociations<'static>, StoreError> {
    validate(connection, conversation, at)?;
    tools_by_locator_at(connection, at, locator, offset, requested, None)
}

pub(super) fn window(
    connection: &Connection,
    conversation: &ConversationId,
    at: &crate::reading::ConversationWindowAt,
    requested: usize,
) -> Result<
    (
        crate::observation::ObservationWindow,
        super::observation_response::PageOwners,
        super::reading::HeadFacts,
    ),
    StoreError,
> {
    let limit = limit(requested)?;
    let selected = super::reading::select_window(connection, conversation, at, limit)?;
    let captured = ObservationReadCut {
        ledger_through: selected.cut.ledger_through,
        surface_revision: selected.cut.surface_revision,
        transcript_total: selected.cut.transcript_total,
        read: selected.cut,
        inherited_through: rustx_transcript::durable::canonical::TranscriptCursor::new(
            selected.inherited_through,
        ),
    };
    validate_canonical_provenance(connection, &captured)?;
    let upper = rustx_transcript::durable::canonical::TranscriptCursor::new(
        captured
            .read
            .transcript
            .checked_add(1)
            .ok_or(StoreError::SequenceExhausted)?,
    );
    let (mut page, evidence) = transcript_at(
        connection,
        &captured,
        Some(selected.before.map_or(upper, |before| before.min(upper))),
        limit,
    )?;
    let fetched = page.headers.len();
    if let crate::reading::ConversationWindowAt::Newer { after, .. } = at {
        page.headers.retain(|header| header.cursor > *after);
    }
    if let Some(cursor) = selected.target_cursor {
        page.headers.retain(|header| header.cursor >= cursor);
    }
    if let crate::reading::ConversationWindowAt::Message { .. } = at
        && !page.headers.iter().any(|header| {
            Some(header.cursor) == selected.target_cursor && header.reference_kind == "message"
        })
    {
        return Err(StoreError::InvalidReference(
            "message is not readable at its native transcript position".into(),
        ));
    }
    if page.headers.len() < fetched
        && let Some(first) = page.headers.first()
    {
        page.next_cursor = Some(first.cursor);
    }
    let newer_cursor = super::reading::newer_cursor(
        &captured.read,
        page.headers.last().map(|header| header.cursor),
    );
    Ok((
        crate::observation::ObservationWindow {
            cut: captured,
            page,
            occupancy: None,
            newer_cursor,
            target: selected.observed_target,
            target_cursor: selected.target_cursor,
        },
        evidence.owners,
        selected.head,
    ))
}

pub fn pending_page(
    connection: &Connection,
    conversation: &ConversationId,
    at: &crate::reading::ConversationReadCut,
    position: crate::observation::PendingPosition,
    page_limit: usize,
) -> Result<crate::observation::PendingHeaderPage, StoreError> {
    let page_limit = limit(page_limit)?;
    let actual = super::reading::cut(connection, conversation)?;
    if !at.reconstructible_from(&actual) {
        return Err(StoreError::ObservationCutExpired);
    }
    pending_headers(connection, at, position, page_limit)
}

pub(super) fn pending_headers(
    connection: &Connection,
    at: &crate::reading::ConversationReadCut,
    position: crate::observation::PendingPosition,
    page_limit: usize,
) -> Result<crate::observation::PendingHeaderPage, StoreError> {
    use crate::observation::PendingPosition;
    let conversation = &at.conversation_id;
    let (total, rows, next_offset) = match position {
        _ if at.pending_total == 0 => (0, Vec::new(), None),
        PendingPosition::AfterSequence(after) => {
            let mut rows = super::inbox::pending_observation_rows(
                connection,
                after,
                at.pending_through,
                page_limit + 1,
            )?;
            let has_more = rows.len() > page_limit;
            rows.truncate(page_limit);
            let next = has_more.then(|| rows.last().expect("nonempty page").sequence.get());
            (at.pending_total, rows, next)
        }
        PendingPosition::FollowupOffset(offset) => {
            let (total, rows) =
                super::inbox::followup_rows(connection, offset, at.pending_through, page_limit)?;
            let end = offset + rows.len() as u64;
            (total, rows, (end < total).then_some(end))
        }
    };
    let headers = rows
        .into_iter()
        .map(|item| {
            Ok(crate::observation::PendingHeader {
                sequence: item.sequence.get(),
                revision: item.revision,
                message: index::pending_message_header(connection, conversation, item.message)?,
                delivery: item.delivery,
                input_id: crate::observation::app_server_input_id(item.correlation.as_deref()),
            })
        })
        .collect::<Result<_, StoreError>>()?;
    Ok(crate::observation::PendingHeaderPage {
        cut: at.clone(),
        total,
        headers,
        next_offset,
    })
}
pub fn pending_value(
    connection: &Connection,
    conversation: &ConversationId,
    at: &crate::reading::ConversationReadCut,
    sequence: u64,
    offset: u64,
    max_bytes: u32,
) -> Result<crate::observation::ObservationValueChunk, StoreError> {
    use rustx_observation::content::{CONTENT_READ_MAX_BYTES, CONTENT_SAFE_INTEGER_MAX};
    if offset > CONTENT_SAFE_INTEGER_MAX
        || sequence > CONTENT_SAFE_INTEGER_MAX
        || max_bytes == 0
        || max_bytes > CONTENT_READ_MAX_BYTES
    {
        return Err(StoreError::InvalidContentRange);
    }
    let actual = super::reading::cut(connection, conversation)?;
    if !at.reconstructible_from(&actual) {
        return Err(StoreError::ObservationCutExpired);
    }
    let item = if sequence <= at.pending_through {
        super::inbox::load_pending_exact(
            connection,
            crate::inbound::InboundSequence::new(sequence),
        )?
    } else {
        None
    }
    .ok_or_else(|| StoreError::InvalidReference("pending source expired".into()))?;
    let encoded = serde_json::to_vec(&rustx_observation::structural_json::encoded(&item.message))
        .map_err(|error| storage(format!("pending detail: {error}")))?;
    let readable_end = encoded.len() as u64;
    if offset > readable_end {
        return Err(StoreError::InvalidContentRange);
    }
    let end_offset = (offset + u64::from(max_bytes)).min(readable_end);
    let start = usize::try_from(offset).map_err(|_| StoreError::InvalidContentRange)?;
    let end = usize::try_from(end_offset).map_err(|_| StoreError::InvalidContentRange)?;
    let bytes = encoded[start..end].to_vec();
    Ok(crate::observation::ObservationValueChunk {
        bytes,
        end_offset,
        readable_end,
        next_offset: (end_offset < readable_end).then_some(end_offset),
    })
}

/// Native C stamps the existing canonical association in its own Journal transaction.
pub fn tool_occurrence(
    connection: &Connection,
    conversation: &ConversationId,
    call: &rustx_identity::ToolCallId,
    attempt: &rustx_identity::AttemptId,
    cut: &ObservationReadCut,
) -> Result<Option<rustx_transcript::message::types::ToolCallOccurrenceRef>, StoreError> {
    validate(connection, conversation, cut)?;
    let value = canonical::tools::scoped_call(
        connection,
        attempt,
        call,
        cut.read.journal,
        cut.ledger_through,
        None,
    )?;
    Ok(value.map(|(message, _, index)| {
        rustx_transcript::message::types::ToolCallOccurrenceRef::new(message, index)
    }))
}

/// Resolves canonical ownership at the same append transaction as the Tool fact.
pub fn tool_occurrence_receipt(
    connection: &Connection,
    event: &rustx_events::types::RuntimeEventEnvelope,
) -> Result<Option<rustx_events::types::ToolObservationOccurrence>, StoreError> {
    use rustx_events::types::RuntimeEvent;
    let call = match &event.event {
        RuntimeEvent::ToolCallRequested { tool_call_id, .. }
        | RuntimeEvent::ToolExecutionStarted { tool_call_id, .. }
        | RuntimeEvent::ToolExecutionProgress { tool_call_id, .. }
        | RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. }
        | RuntimeEvent::ToolExecutionFailed { tool_call_id, .. }
        | RuntimeEvent::ToolExecutionSettlementControlFailed { tool_call_id, .. } => tool_call_id,
        RuntimeEvent::ToolMessageCommitted { message_id, .. } => {
            let occurrence: Option<(u64,u32)> = connection.query_row_cached(
                "SELECT a.message_ordinal,json_extract(r.record,'$.message.occurrence.block_index')
                 FROM conversation_entries r JOIN conversation_entries a ON a.message_id=json_extract(r.record,'$.message.occurrence.assistant_message_id')
                 WHERE r.message_id=?1 AND r.message_role=3", [message_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional().map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
            return occurrence
                .map(|(position, index)| {
                    occurrence_at(
                        connection,
                        position,
                        rustx_transcript::message::types::ContentBlockIndex::new(index),
                    )
                })
                .transpose();
        }
        _ => return Ok(None),
    };
    let Some(attempt) = &event.attempt_id else {
        return Ok(None);
    };
    let value = canonical::tools::scoped_call(
        connection,
        attempt,
        call,
        event.sequence,
        i64::MAX as u64,
        None,
    )?;
    value
        .map(|(_, position, index)| occurrence_at(connection, position, index))
        .transpose()
}

fn occurrence_at(
    connection: &Connection,
    ledger_position: u64,
    block_index: rustx_transcript::message::types::ContentBlockIndex,
) -> Result<rustx_events::types::ToolObservationOccurrence, StoreError> {
    let owner = canonical::tools::assistant(connection, ledger_position)?;
    let (tool_ordinal, _) = canonical::tools::call_at(&owner, block_index)?;
    Ok(rustx_events::types::ToolObservationOccurrence {
        tool_ordinal,
        ledger_position,
        block_index,
    })
}

/// Ordinary user messages in first-appearance order through a Surface revision.
pub fn surface_boundaries(
    connection: &Connection,
    conversation: &ConversationId,
    through: crate::working_set::SurfaceRevision,
    offset: u64,
    requested: usize,
) -> Result<crate::observation::SurfaceBoundaryHeaderPage, StoreError> {
    let limit = limit(requested)?;
    let actual: u64 = connection
        .query_row(
            "SELECT surface_revision FROM conversations WHERE rowid=rustx_conversation_row()",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        .unwrap_or(0);
    if through.get() > actual {
        return Err(StoreError::InvalidReference(
            "Surface boundary revision is newer than native head".into(),
        ));
    }
    let total: u64 = connection
        .query_row_cached(
            "SELECT COUNT(message_ordinal) FROM ledger_entries WHERE complete_input IS NOT NULL AND message_ordinal<=?1",
            [through.get()],
            |row| row.get(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    if offset > total {
        return Err(StoreError::InvalidReference(
            "Surface boundary offset beyond native frontier".into(),
        ));
    }
    let mut statement = connection
        .prepare_cached(
            "SELECT message_ordinal, header_json, CASE WHEN octet_length(record)<=16384 THEN record END
             FROM ledger_entries WHERE complete_input IS NOT NULL AND message_ordinal<=?1
             ORDER BY message_ordinal LIMIT ?2 OFFSET ?3",
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let rows = statement
        .query_map(params![through.get(), limit, offset], |row| {
            Ok((
                row.get::<_, u64>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut boundaries = Vec::new();
    for row in rows {
        let (revision, bytes, record) = row.map_err(|error| storage(error.to_string()))?;
        boundaries.push(crate::observation::SurfaceBoundaryHeader {
            surface_revision: crate::working_set::SurfaceRevision::new(revision),
            header: index::page_message(connection, &bytes, conversation, record.as_deref())?,
        });
    }
    let next = offset
        .checked_add(boundaries.len() as u64)
        .ok_or(StoreError::SequenceExhausted)?;
    if boundaries.len() as u64 != (total - offset).min(limit as u64) {
        return Err(storage("native Surface boundary index incomplete"));
    }
    Ok(crate::observation::SurfaceBoundaryHeaderPage {
        through,
        total,
        boundaries,
        next_offset: (next < total).then_some(next),
    })
}

impl<'read, 'connection> ValidatedCut<'read, 'connection> {
    pub fn new(
        transaction: &'read Transaction<'connection>,
        conversation: &ConversationId,
        expected: &'read ObservationReadCut,
    ) -> Result<Self, StoreError> {
        let (actual, head) = validate_actual(transaction, conversation, expected)?;
        Ok(Self {
            transaction,
            expected,
            actual,
            head,
            changes: transaction.total_changes(),
            states: Self::states(transaction)?,
        })
    }
    fn states(
        connection: &Connection,
    ) -> Result<(rusqlite::TransactionState, rusqlite::TransactionState), StoreError> {
        Ok((
            connection
                .transaction_state(Some("main"))
                .map_err(|error| storage(error.to_string()))?,
            connection
                .transaction_state(Some("temp"))
                .map_err(|error| storage(error.to_string()))?,
        ))
    }
    pub fn connection(&self) -> Result<&Connection, StoreError> {
        let states = Self::states(self.transaction)?;
        if self.transaction.is_autocommit()
            || self.transaction.total_changes() != self.changes
            || states.0 != self.states.0
            || (states.1 != self.states.1
                && !(self.states.1 == rusqlite::TransactionState::None
                    && states.1 == rusqlite::TransactionState::Read))
        {
            return Err(storage("validated observation transaction changed"));
        }
        Ok(self.transaction)
    }
    #[must_use]
    pub fn expected(&self) -> &ObservationReadCut {
        self.expected
    }
    #[must_use]
    pub fn actual(&self) -> &ObservationReadCut {
        &self.actual
    }
}

#[cfg(test)]
#[path = "observation_source_read_tests.rs"]
mod source_read_tests;

pub(super) use store::identity_fields_from_lengths;
pub use store::response_identity_fields;

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static TOOL_OWNER_DECODE_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    static DISABLE_TOOL_OWNER_REUSE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
mod tool_owner_work_tests {
    use super::*;

    #[test]
    fn matching_validated_owner_avoids_redecoding_and_changed_source_is_checked() {
        let store = crate::Session::in_memory(ConversationId::generate()).unwrap();
        let (mut proposal, _) = crate::sqlite::test_support::derived_enrichment_proposal();
        let MessageBlock::Assistant(assistant) = &mut proposal else {
            unreachable!()
        };
        assistant.id = rustx_identity::MessageId::new("escaped \" owner");
        store.initialize(&[proposal]).unwrap();
        let cut = store.observation_read_cut().unwrap();
        let connection = store.lock().unwrap();
        let bytes: Vec<u8> = connection
            .query_row(
                "SELECT header_json FROM ledger_entries WHERE message_ordinal=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let known: ToolOwner = serde_json::from_slice(&bytes).unwrap();
        let locator =
            rustx_observation::content::CanonicalContentLocator::ByLedgerPosition { position: 1 };

        TOOL_OWNER_DECODE_WORK.with(|work| work.set((0, 0)));
        crate::sqlite::query_work::capture(&connection);
        let baseline = tool_owner(&connection, &cut, &locator, 0, None).unwrap();
        let baseline_sql = crate::sqlite::query_work::finish(&connection);
        let baseline_work = TOOL_OWNER_DECODE_WORK.with(|work| work.replace((0, 0)));
        crate::sqlite::query_work::capture(&connection);
        let reused = tool_owner(&connection, &cut, &locator, 0, Some((&bytes, &known))).unwrap();
        let reused_sql = crate::sqlite::query_work::finish(&connection);
        let reused_work = TOOL_OWNER_DECODE_WORK.with(|work| work.replace((0, 0)));
        assert_eq!(
            serde_json::to_vec(&baseline).unwrap(),
            serde_json::to_vec(&reused).unwrap()
        );
        assert_eq!(baseline_work, (1, bytes.len()));
        assert_eq!(reused_work, (0, 0));
        let counts =
            |sql: &std::collections::BTreeMap<_, crate::sqlite::query_work::Executions>| {
                sql.values().fold((0, 0, 0), |(calls, steps, rows), work| {
                    (
                        calls + work.calls,
                        steps + work.total_steps,
                        rows + work.rows,
                    )
                })
            };
        assert_eq!(counts(&baseline_sql), counts(&reused_sql));
        println!(
            "owner header bytes={} decode before={baseline_work:?} after={reused_work:?}; SQL (calls, steps, rows) before={:?} after={:?}",
            bytes.len(),
            counts(&baseline_sql),
            counts(&reused_sql)
        );

        connection
            .execute("UPDATE entries SET header_json=x'7b'", [])
            .unwrap();
        assert!(tool_owner(&connection, &cut, &locator, 0, Some((&bytes, &known))).is_err());
        assert_eq!(
            TOOL_OWNER_DECODE_WORK.with(|work| work.replace((0, 0))),
            (1, 1)
        );
        connection
            .execute(
                "UPDATE entries SET message_ordinal=2, header_json=?1 WHERE message_ordinal=1",
                [&bytes],
            )
            .unwrap();
        assert!(tool_owner(&connection, &cut, &locator, 0, Some((&bytes, &known))).is_err());
    }

    #[test]
    fn checkpoint_head_reuses_inline_owner_without_more_sql() {
        use crate::sqlite::test_support::derived_enrichment_proposal;
        use crate::sqlite::test_support::{envelope, store};
        use crate::sqlite::test_support::{response_complete, response_message, response_start};
        use rustx_events::types::RuntimeEvent;

        for tool in [false, true] {
            let store = store();
            store.initialize(&[]).unwrap();
            let attempt = response_start(&store, "owner-work");
            if tool {
                let (proposal, _) = derived_enrichment_proposal();
                store
                    .append_canonical_with_event(
                        &proposal,
                        envelope(
                            store.conversation_id(),
                            "owner-work-proposal",
                            Some(attempt.clone()),
                            RuntimeEvent::AssistantMessageCommitted {
                                aborted: false,
                                message_id: proposal.id().clone(),
                            },
                        ),
                    )
                    .unwrap();
            } else {
                response_message(&store, &attempt, "owner-work-text");
            }
            response_complete(&store, &attempt);
            let cut = store.observation_read_cut().unwrap();
            for _ in 0..2 {
                store
                    .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
                    .unwrap();
            }
            let sample = |disable| {
                DISABLE_TOOL_OWNER_REUSE.with(|flag| flag.set(disable));
                TOOL_OWNER_DECODE_WORK.with(|work| work.set((0, 0)));
                {
                    let connection = store.lock().unwrap();
                    crate::sqlite::query_work::capture(&connection);
                }
                let head = store
                    .observation_checkpoint_head(&cut, cut.read.journal, 32, &|| false)
                    .unwrap();
                let sql = {
                    let connection = store.lock().unwrap();
                    crate::sqlite::query_work::finish(&connection)
                };
                let decoded = TOOL_OWNER_DECODE_WORK.with(|work| work.replace((0, 0)));
                DISABLE_TOOL_OWNER_REUSE.with(|flag| flag.set(false));
                let counts = sql.values().fold((0, 0, 0), |(calls, steps, rows), work| {
                    (
                        calls + work.calls,
                        steps + work.total_steps,
                        rows + work.rows,
                    )
                });
                (head, decoded, counts)
            };
            let (before, before_decode, before_sql) = sample(true);
            let (after, after_decode, after_sql) = sample(false);
            assert_eq!(before, after);
            assert_eq!(
                serde_json::to_vec(&before.transcript).unwrap(),
                serde_json::to_vec(&after.transcript).unwrap()
            );
            if tool {
                assert!(
                    before_sql.0 > after_sql.0
                        && before_sql.1 > after_sql.1
                        && before_sql.2 > after_sql.2
                );
            } else {
                assert_eq!(before_sql, after_sql);
            }
            assert_eq!(after_decode, (0, 0));
            assert_eq!(before_decode.0, usize::from(tool));
            println!(
                "tool={tool}: owner decode before={before_decode:?} after={after_decode:?}; SQL (statements, VM steps, rows) before={before_sql:?} after={after_sql:?}"
            );
        }
    }
}

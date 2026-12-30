//! Native-transaction descriptor indexes with bounded physical observation reads.

use crate::sqlite::statements::FixedStatements;
#[cfg(any(test, feature = "test-hooks"))]
use index::record_descriptor_work;
#[cfg(any(test, feature = "test-hooks"))]
pub use index::{descriptor_work, take_publication_capture_work};
use rusqlite::Transaction;
#[cfg(test)]
pub mod tests;

pub(super) mod canonical_blocks;
pub mod index;
mod store;
use super::{
    Connection, ConversationStoreError, OptionalExtension, canonical, nonnegative, params,
    seq_to_i64, storage,
};
use crate::observation::transcript::RuntimeClientTranscriptEntry;
use crate::observation::{
    HEADER_ENCODED_MAX, HEADER_PAGE_MAX, MessageHeader, MessageHeaderPage, ObservationReadCut,
    TranscriptHeader, TranscriptHeaderPage,
};
use rustx_types::message::types::{ContextKind, InboundKind, MessageBlock};
use rustx_types::observation::bounded::bounded_bytes;
use rustx_types::runtime::identity::ConversationId;

pub fn cut(
    connection: &Connection,
    conversation: &ConversationId,
) -> Result<ObservationReadCut, ConversationStoreError> {
    read_cut(connection, conversation, None)
}

pub(super) fn store_cut(
    connection: &Connection,
    store: &super::SqliteConversationStore,
) -> Result<ObservationReadCut, ConversationStoreError> {
    read_cut(
        connection,
        &store.conversation_id,
        Some(&store.conn.history_cache),
    )
}

pub(super) fn read_cut(
    connection: &Connection,
    conversation: &ConversationId,
    cache: Option<&super::history_cache::Owner>,
) -> Result<ObservationReadCut, ConversationStoreError> {
    let (read, inherited_through) = super::reading::read_cut(connection, conversation, cache)?;
    Ok(ObservationReadCut {
        ledger_through: read.ledger_through,
        transcript_total: read.transcript_total,
        surface_revision: read.surface_revision,
        read,
        inherited_through: crate::TranscriptCursor::new(inherited_through),
    })
}

fn validate_history(
    connection: &Connection,
    conversation: &ConversationId,
    expected: &ObservationReadCut,
) -> Result<(), ConversationStoreError> {
    let actual = validate_actual(connection, conversation, expected)?;
    if !super::reading::matches_entry(connection, &actual.read, &expected.read)? {
        return Err(ConversationStoreError::ObservationCutExpired);
    }
    Ok(())
}

fn validate_actual(
    connection: &Connection,
    conversation: &ConversationId,
    expected: &ObservationReadCut,
) -> Result<ObservationReadCut, ConversationStoreError> {
    let actual = cut(connection, conversation)?;
    if expected.read.ledger_through != expected.ledger_through
        || expected.read.surface_revision != expected.surface_revision
        || expected.read.transcript_total != expected.transcript_total
        || !expected.read.reconstructible_immutable_from(&actual.read)
        || expected.inherited_through != actual.inherited_through
    {
        return Err(ConversationStoreError::ObservationCutExpired);
    }
    validate_canonical_provenance(connection, expected)?;
    Ok(actual)
}

/// Facts from the actual native head, authenticated for one borrowed transaction.
/// This is deliberately not a transferable cut or a connection-wide cache. The
/// consumers are read-only; the guard also rejects an intervening write/upgrade,
/// including a write subsequently rolled back to a savepoint.
pub struct ValidatedCut<'read, 'connection> {
    transaction: &'read Transaction<'connection>,
    expected: &'read ObservationReadCut,
    actual: ObservationReadCut,
    changes: u64,
    states: (rusqlite::TransactionState, rusqlite::TransactionState),
}

pub fn validate(
    connection: &Connection,
    conversation: &ConversationId,
    expected: &ObservationReadCut,
) -> Result<(), ConversationStoreError> {
    validate_actual(connection, conversation, expected).map(|_| ())
}
fn validate_canonical_provenance(
    connection: &Connection,
    expected: &ObservationReadCut,
) -> Result<(), ConversationStoreError> {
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
        return Err(ConversationStoreError::InvalidReference(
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
    use rustx_types::message::types::{
        AssistantContentBlock as Assistant, UserContentBlock as User,
    };
    match message {
        MessageBlock::User(user)=>user.content.iter().any(|block|matches!(block,User::Text(text) if text.text.split_whitespace().next().is_some())),
        MessageBlock::Assistant(assistant)=>assistant.content.iter().any(|block|match block {Assistant::Text(text)=>text.text.split_whitespace().next().is_some(),Assistant::Refusal(text)=>text.text.split_whitespace().next().is_some(),_=>false}),
        MessageBlock::Tool(_)=>false,
    }
}
fn identity(connection: &Connection) -> Result<ConversationId, ConversationStoreError> {
    let id: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |row| row.get(0))
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    ConversationId::parse(id).map_err(storage)
}
pub(super) fn message_locator(
    message_id: &rustx_types::runtime::identity::MessageId,
    position: u64,
) -> rustx_types::observation::content::CanonicalContentLocator {
    if message_id.as_str().len() <= 256 {
        rustx_types::observation::content::CanonicalContentLocator::ByMessageId {
            message_id: message_id.clone(),
        }
    } else {
        rustx_types::observation::content::CanonicalContentLocator::ByLedgerPosition { position }
    }
}
fn limit(limit: usize) -> Result<usize, ConversationStoreError> {
    if limit == 0 || limit > HEADER_PAGE_MAX {
        return Err(ConversationStoreError::InvalidReference(
            "observation page limit must be 1..32".into(),
        ));
    }
    Ok(limit)
}
fn enrich_message_header(
    connection: &Connection,
    cut: &ObservationReadCut,
    bytes: &[u8],
    header: &mut MessageHeader,
) -> Result<(), ConversationStoreError> {
    if header.role != "assistant" || header.tool_call_count == 0 {
        return Ok(());
    }
    let locator = header
        .locator
        .as_ref()
        .ok_or_else(|| storage("native Tool descriptor locator unavailable"))?;
    let owner = ToolOwner::from_header(header);
    let associations = tools_by_locator_at(connection, cut, locator, 0, 32, Some((bytes, &owner)))?;
    let page = super::observation_tools::page_at(
        connection,
        &cut.read.conversation_id,
        cut,
        associations,
        None,
    )?;
    crate::observation::tool::enrich_message(header, &page)
        .map_err(|error| storage(format!("{error:?}")))
}

// Both the access path and the physical window are part of the read contract.
// Filtering by kind must never make SQLite scan/sort that kind's entire history,
// or walk beyond the requested ledger window when a descriptor is missing.
pub const MESSAGE_HEADERS_SQL: &str = "SELECT header_json FROM ledger_message_headers WHERE message_ordinal>?1 AND message_ordinal<=?2 AND header_json IS NOT NULL ORDER BY message_ordinal";

pub fn messages(
    connection: &Connection,
    conversation: &ConversationId,
    at: &ObservationReadCut,
    offset: Option<u64>,
    requested: usize,
) -> Result<MessageHeaderPage, ConversationStoreError> {
    validate(connection, conversation, at)?;
    message_headers(connection, at, offset, requested)
}

pub(super) fn receipt_headers(
    connection: &Connection,
    at: &ObservationReadCut,
) -> Result<Vec<MessageHeader>, ConversationStoreError> {
    validate_canonical_provenance(connection, at)?;
    Ok(message_headers(connection, at, None, 8)?.headers)
}

fn message_headers(
    connection: &Connection,
    at: &ObservationReadCut,
    offset: Option<u64>,
    requested: usize,
) -> Result<MessageHeaderPage, ConversationStoreError> {
    let limit = limit(requested)?;
    let total = at.ledger_through;
    let offset = offset.unwrap_or_else(|| total.saturating_sub(limit as u64));
    if offset > total {
        return Err(ConversationStoreError::InvalidReference(
            "message header offset beyond native frontier".into(),
        ));
    }
    let through = offset + (total - offset).min(limit as u64);
    let mut statement = connection
        .prepare_cached(MESSAGE_HEADERS_SQL)
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let rows = statement
        .query_map(params![seq_to_i64(offset)?, seq_to_i64(through)?], |row| {
            row.get::<_, Vec<u8>>(0)
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut headers = Vec::new();
    for row in rows {
        let bytes = row.map_err(|error| storage(error.to_string()))?;
        if bytes.len() > HEADER_ENCODED_MAX {
            return Err(storage("oversized observation index"));
        }
        let mut header: MessageHeader =
            serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string()))?;
        let expected = offset + headers.len() as u64 + 1;
        if header.ledger_position != Some(expected) {
            return Err(storage("native message descriptor index incomplete"));
        }
        enrich_message_header(connection, at, &bytes, &mut header)?;
        headers.push(header);
    }
    if headers.len() as u64 != (total - offset).min(limit as u64) {
        return Err(storage("native message descriptor index incomplete"));
    }
    let next = offset
        .checked_add(headers.len() as u64)
        .ok_or(ConversationStoreError::SequenceExhausted)?;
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
/// Exact source identity retained after ordinary descriptor and Tool validation.
/// Tool bytes come from their existing bounded encoding, never a second pass.
pub const TRANSCRIPT_ROW_PROOF_BYTES: usize = 786_432;

pub struct TranscriptRowProof {
    cursor: u64,
    kind: String,
    identity: String,
    ledger: Option<u64>,
    journal: u64,
    bytes: Vec<u8>,
    tools: Option<super::observation_tools::PageProof>,
    admitted_tools: usize,
    descriptor: std::sync::Arc<TranscriptDescriptor>,
}

/// Only the descriptor metadata is retained here. The body already belongs to
/// the prepared row; retaining another decoded message would duplicate it.
pub struct TranscriptDescriptor {
    header: TranscriptHeader,
    tool_locator: Option<rustx_types::observation::content::CanonicalContentLocator>,
    tool_owner: Option<ToolOwner>,
    retained_bytes: usize,
}

pub struct TranscriptDescriptorSource<'a> {
    pub cursor: u64,
    pub kind: &'a str,
    pub identity: &'a str,
    pub ledger: Option<u64>,
    pub journal: u64,
    pub bytes: &'a [u8],
}

pub fn transcript_validated(
    validated: &ValidatedCut<'_, '_>,
    requested: usize,
    owner: &super::observation_response::Owner,
) -> Result<(TranscriptHeaderPage, Vec<TranscriptRowProof>), ConversationStoreError> {
    let mut proofs = Vec::new();
    let page = transcript_at(
        validated.connection()?,
        &validated.expected().read.conversation_id,
        validated.expected(),
        None,
        requested,
        Some((validated, owner, &mut proofs)),
    )?;
    Ok((page, proofs))
}

#[allow(clippy::too_many_lines)]
fn transcript_at(
    connection: &Connection,
    conversation: &ConversationId,
    at: &ObservationReadCut,
    before: Option<crate::TranscriptCursor>,
    requested: usize,
    mut reuse: Option<(
        &ValidatedCut<'_, '_>,
        &super::observation_response::Owner,
        &mut Vec<TranscriptRowProof>,
    )>,
) -> Result<TranscriptHeaderPage, ConversationStoreError> {
    let limit = limit(requested)?;
    let head = at.read.transcript.saturating_add(1);
    let before = before.map_or(head, crate::TranscriptCursor::get);
    let mut statement=connection.prepare_cached("SELECT t.position,t.native_reference_kind,CASE WHEN t.native_reference_kind='message' THEN COALESCE(json_extract(t.header_json,'$.identity'),'ledger:'||t.ledger_position) ELSE COALESCE(json_extract(t.header_json,'$.reference_id'),'transcript:'||t.position) END,t.header_json,t.ledger_position,t.journal_position FROM visible_transcript t WHERE t.position<?1 AND t.position<=?2 ORDER BY t.position DESC LIMIT ?3").map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let rows = statement
        .query_map(
            params![
                seq_to_i64(before)?,
                seq_to_i64(at.read.transcript)?,
                limit + 1,
            ],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<Vec<u8>>>(3)?,
                    row.get::<_, Option<u64>>(4)?,
                    row.get::<_, Option<u64>>(5)?,
                ))
            },
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut headers = Vec::new();
    let mut recovery_sources = Vec::new();
    let mut retained_proof_bytes = 0;
    let mut more = false;
    for row in rows {
        let (position, kind, id, bytes, ledger, journal) =
            row.map_err(|error| storage(error.to_string()))?;
        if headers.len() == limit {
            more = true;
            break;
        }
        let bytes =
            bytes.ok_or_else(|| storage("native transcript descriptor index incomplete"))?;
        let id = id.ok_or_else(|| storage("native transcript descriptor identity unavailable"))?;
        let journal =
            journal.ok_or_else(|| storage("native transcript descriptor proof unavailable"))?;
        if ledger.is_some_and(|position| position > at.ledger_through) || journal > at.read.journal
        {
            return Err(ConversationStoreError::InvalidReference(
                "native transcript descriptor exceeds captured source cut".into(),
            ));
        }
        if bytes.len() > HEADER_ENCODED_MAX {
            return Err(storage("oversized observation index"));
        }
        let cursor = crate::TranscriptCursor::new(nonnegative(position, "transcript header")?);
        let mut tool_locator = None;
        let mut known_owner = None;
        let mut tool_proof = None;
        let mut reusable = false;
        let cached = reuse
            .as_ref()
            .map(|(_, owner, _)| {
                owner.transcript_descriptor(&TranscriptDescriptorSource {
                    cursor: cursor.get(),
                    kind: &kind,
                    identity: &id,
                    ledger,
                    journal,
                    bytes: &bytes,
                })
            })
            .transpose()?
            .flatten();
        let mut descriptor = None;
        let mut header = if let Some((prior, body)) = cached {
            #[cfg(any(test, feature = "test-hooks"))]
            record_descriptor_work(true);
            let mut header = prior.header.clone();
            header.display = Some(body.undecorated_value());
            tool_locator.clone_from(&prior.tool_locator);
            known_owner.clone_from(&prior.tool_owner);
            descriptor = Some(prior);
            reusable = true;
            header
        } else if kind == "message" {
            #[cfg(any(test, feature = "test-hooks"))]
            record_descriptor_work(false);
            let message: MessageHeader =
                serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string()))?;
            if message.ledger_position != ledger {
                return Err(storage(
                    "native transcript descriptor ledger proof mismatch",
                ));
            }
            if message.role == "assistant" && message.tool_call_count > 0 {
                tool_locator.clone_from(&message.locator);
                known_owner = Some(ToolOwner::from_header(&message));
            }
            reusable = message.display.is_some();
            transcript_message_header(cursor, kind.clone(), id.clone(), message)
        } else {
            #[cfg(any(test, feature = "test-hooks"))]
            record_descriptor_work(false);
            serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string()))?
        };
        header.cursor = cursor;
        if let Some(display) = &mut header.display {
            display.cursor = cursor.into();
        }
        if reusable && reuse.is_some() && descriptor.is_none() {
            let display = header.display.take();
            let retained_bytes = super::observation_codec::public_length(
                &(&header, &tool_locator, &known_owner),
                usize::MAX,
            )?;
            descriptor = Some(std::sync::Arc::new(TranscriptDescriptor {
                header: header.clone(),
                tool_locator: tool_locator.clone(),
                tool_owner: known_owner.clone(),
                retained_bytes,
            }));
            header.display = display;
        }
        if let Some(locator) = tool_locator {
            let tools = if let Some((validated, _, _)) = &reuse {
                let (tools, proof) = super::observation_tools::page_validated(
                    validated,
                    &locator,
                    0,
                    32,
                    known_owner.as_ref().map(|owner| (bytes.as_slice(), owner)),
                )?;
                tool_proof = Some(proof);
                tools
            } else {
                super::observation_tools::page(connection, conversation, at, &locator, 0, 32)?
            };
            enrich_transcript_tools(&mut header, &tools)?;
        }
        if reusable && let Some((_, _, proofs)) = &mut reuse {
            let admitted_tools = header.tool_calls.len();
            if let Some(proof) = &mut tool_proof {
                proof.retain_prefix(admitted_tools);
            }
            let proof = TranscriptRowProof {
                cursor: cursor.get(),
                kind,
                identity: id,
                ledger,
                journal,
                bytes,
                tools: tool_proof,
                admitted_tools,
                descriptor: descriptor.expect("display row retains descriptor metadata"),
            };
            let retained_bytes = proof.retained_bytes();
            if retained_proof_bytes + retained_bytes <= TRANSCRIPT_ROW_PROOF_BYTES {
                retained_proof_bytes += retained_bytes;
                proofs.push(proof);
            }
        }
        recovery_sources.push(journal);
        headers.push(header);
    }
    let next_cursor = more
        .then(|| headers.last().map(|header| header.cursor))
        .flatten();
    let model_recovery = super::observation_model_recovery::read(
        connection,
        at,
        headers.iter().zip(recovery_sources),
        before == head,
    )?;
    headers.reverse();
    Ok(TranscriptHeaderPage {
        model_recovery: model_recovery.map(std::sync::Arc::new),
        cut: at.clone(),
        total: at.transcript_total,
        headers,
        next_cursor,
    })
}

pub fn transcript(
    connection: &Connection,
    conversation: &ConversationId,
    at: &ObservationReadCut,
    before: Option<crate::TranscriptCursor>,
    requested: usize,
) -> Result<TranscriptHeaderPage, ConversationStoreError> {
    validate(connection, conversation, at)?;
    transcript_at(connection, conversation, at, before, requested, None)
}
fn enrich_transcript_tools(
    header: &mut TranscriptHeader,
    tools: &crate::observation::NativeToolObservationPage,
) -> Result<(), ConversationStoreError> {
    if header.message.is_some() {
        crate::observation::tool::enrich_transcript_header(header, tools)
    } else {
        crate::observation::tool::enrich_loaded_transcript_header(header, tools)
    }
    .map_err(|error| storage(format!("{error:?}")))
}

fn transcript_message_header(
    cursor: crate::TranscriptCursor,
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
            display: Some(RuntimeClientTranscriptEntry {
                input_id: message.input_id,
                inbound: message.inbound,
                cursor: cursor.into(),
                item: crate::observation::transcript::RuntimeClientTranscriptItem::Message {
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
    message_id: &rustx_types::runtime::identity::MessageId,
) -> Result<Option<MessageHeader>, ConversationStoreError> {
    let bytes: Option<Vec<u8>> = connection
        .query_row_cached(
            "SELECT header_json FROM ledger_entries WHERE message_id=?1 AND header_json IS NOT NULL",
            [message_id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    bytes
        .map(|bytes| {
            if bytes.len() > HEADER_ENCODED_MAX {
                return Err(storage("oversized native message header"));
            }
            serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string()))
        })
        .transpose()
}
fn block_header(
    connection: &Connection,
    conversation: &ConversationId,
    position: u64,
    message: &MessageBlock,
    index: usize,
) -> Result<crate::observation::MessageBlockHeader, ConversationStoreError> {
    use rustx_types::observation::content::{ContentRepresentation as Rep, ContentSource};
    let (kind, field, value) = canonical_blocks::shape(message, index)
        .ok_or_else(|| storage("canonical block coordinate is absent"))?;
    let block_index = rustx_types::message::types::ContentBlockIndex::new(
        u32::try_from(index).map_err(|_| storage("canonical block index exhausted"))?,
    );
    let locator = message_locator(message.id(), position);
    let source = ContentSource::CanonicalMessageBlock {
        component: rustx_types::observation::content::CanonicalContentComponent::Payload,
        locator: locator.clone(),
        block_index,
    };
    let representations: &[Rep] = match kind {
        "text" | "reasoning" | "refusal" => &[Rep::Utf8Text],
        "tool_call" => &[Rep::RawJsonUtf8, Rep::CanonicalJsonV1],
        "image" | "file" => &[Rep::CanonicalJsonV1, Rep::BinaryBytes],
        _ => &[Rep::CanonicalJsonV1],
    };
    let mut content = Vec::new();
    for &representation in representations {
        if let Some(reference) = crate::sqlite::content::canonical_descriptor_at_position(
            connection,
            conversation,
            &source,
            representation,
            position,
        )? {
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
    if value.is_none() {
        let metadata_source = ContentSource::CanonicalMessageBlock {
            component: rustx_types::observation::content::CanonicalContentComponent::BlockMetadata,
            locator,
            block_index,
        };
        if let Some(reference) = crate::sqlite::content::canonical_descriptor_at_position(
            connection,
            conversation,
            &metadata_source,
            Rep::CanonicalJsonV1,
            position,
        )? {
            content.push(crate::observation::cut::ContentBinding {
                source_path: None,
                path: vec!["value".into()],
                content_ref: reference.into(),
                deferred: true,
            });
        }
    }
    let header = crate::observation::MessageBlockHeader {
        block_index,
        kind: kind.into(),
        deferred: value.is_none(),
        value,
        content,
    };
    if rustx_types::observation::preflight::bounded_fit(&header, HEADER_ENCODED_MAX) != Some(true) {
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
    message_id: &rustx_types::runtime::identity::MessageId,
    offset: u64,
    requested: usize,
) -> Result<crate::observation::MessageBlockHeaderPage, ConversationStoreError> {
    blocks_by_locator(
        connection,
        conversation,
        at,
        &rustx_types::observation::content::CanonicalContentLocator::ByMessageId {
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
    locator: &rustx_types::observation::content::CanonicalContentLocator,
    offset: u64,
    requested: usize,
) -> Result<crate::observation::MessageBlockHeaderPage, ConversationStoreError> {
    validate(connection, conversation, at)?;
    let limit = limit(requested)?;
    let position = crate::sqlite::content::canonical_position(connection, locator)?;
    if position > at.ledger_through {
        return Err(ConversationStoreError::InvalidReference(
            "canonical block source beyond captured cut".into(),
        ));
    }
    let message = canonical_blocks::load(connection, position)?;
    let count = canonical_blocks::count(&message);
    if offset > count as u64 {
        return Err(ConversationStoreError::InvalidReference(
            "canonical block offset beyond captured source".into(),
        ));
    }
    let start = usize::try_from(offset).map_err(|_| ConversationStoreError::SequenceExhausted)?;
    let end = count.min(start.saturating_add(limit));
    let headers = (start..end)
        .map(|index| block_header(connection, conversation, position, &message, index))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(crate::observation::MessageBlockHeaderPage {
        cut: at.clone(),
        message_id: (message.id().as_str().len() <= 256).then(|| message.id().clone()),
        locator: rustx_types::observation::content::CanonicalContentLocator::ByLedgerPosition {
            position,
        },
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
    attempt: Option<&rustx_types::runtime::identity::AttemptId>,
    requested: usize,
) -> Result<Vec<crate::observation::ObservationEventHeader>, ConversationStoreError> {
    let limit = limit(requested)?;
    if kinds.len() > 16
        || kinds.iter().any(|kind| kind.len() > 128)
        || kinds
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != kinds.len()
    {
        return Err(ConversationStoreError::InvalidReference(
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
    attempt: Option<&rustx_types::runtime::identity::AttemptId>,
) -> Result<Option<crate::observation::ObservationEventHeader>, ConversationStoreError> {
    let bound = before.map(seq_to_i64).transpose()?.unwrap_or(i64::MAX);
    let (sql, parameters) = if let Some(attempt) = attempt {
        (
            concat!(
                "SELECT wire_sequence FROM entries INDEXED BY entries_journal_attempt_kind_idx WHERE conversation_id=rustx_conversation_row() AND attempt_key = ",
                crate::sqlite::event_owner_key::attempt_parameter!("?1"),
                " AND event_kind_key=?2 AND wire_sequence<=?3 AND wire_sequence<?4 ORDER BY wire_sequence DESC LIMIT 1"
            ),
            vec![
                rusqlite::types::Value::Text(attempt.to_string()),
                super::event_kind_key::parameter(kind),
                rusqlite::types::Value::Integer(seq_to_i64(through)?),
                rusqlite::types::Value::Integer(bound),
            ],
        )
    } else {
        (
            concat!(
                "SELECT wire_sequence FROM entries INDEXED BY entries_journal_kind_idx WHERE conversation_id=rustx_conversation_row() AND ",
                "event_kind_key",
                "=?1",
                " AND wire_sequence<=?2 AND wire_sequence<?3 ORDER BY wire_sequence DESC LIMIT 1"
            ),
            vec![
                super::event_kind_key::parameter(kind),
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
    message_id: &rustx_types::runtime::identity::MessageId,
    offset: u64,
    requested: usize,
) -> Result<crate::observation::ToolAssociationHeaderPage, ConversationStoreError> {
    tools_by_locator(
        connection,
        conversation,
        at,
        &rustx_types::observation::content::CanonicalContentLocator::ByMessageId {
            message_id: message_id.clone(),
        },
        offset,
        requested,
    )
}

#[derive(Clone, serde::Serialize)]
pub struct ToolOwner {
    identity: Option<rustx_types::runtime::identity::MessageId>,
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
    position: u64,
    offset: u64,
    known: Option<(&[u8], &ToolOwner)>,
) -> Result<ToolOwner, ConversationStoreError> {
    let bytes:Vec<u8>=connection.query_row_cached("SELECT header_json FROM ledger_entries WHERE message_ordinal=?1 AND (header_journal<=?2 OR conversation_id<>rustx_conversation_row()) AND header_json IS NOT NULL",params![position,at.read.journal],|row|row.get(0)).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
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
        let header: MessageHeader =
            serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string()))?;
        ToolOwner::from_header(&header)
    };
    if assistant.role != "assistant"
        || assistant
            .ledger_position
            .is_none_or(|position| position > at.ledger_through)
        || offset > assistant.block_count
    {
        return Err(ConversationStoreError::InvalidReference(
            "canonical Tool owner outside read cut".into(),
        ));
    }
    Ok(assistant)
}

pub fn tools_by_locator_validated(
    validated: &ValidatedCut<'_, '_>,
    locator: &rustx_types::observation::content::CanonicalContentLocator,
    offset: u64,
    requested: usize,
    known: Option<(&[u8], &ToolOwner)>,
) -> Result<crate::observation::ToolAssociationHeaderPage, ConversationStoreError> {
    tools_by_locator_at(
        validated.connection()?,
        validated.expected(),
        locator,
        offset,
        requested,
        known,
    )
}

fn tools_by_locator_at(
    connection: &Connection,
    at: &ObservationReadCut,
    locator: &rustx_types::observation::content::CanonicalContentLocator,
    offset: u64,
    requested: usize,
    known: Option<(&[u8], &ToolOwner)>,
) -> Result<crate::observation::ToolAssociationHeaderPage, ConversationStoreError> {
    let limit = limit(requested)?;
    let position = crate::sqlite::content::canonical_position(connection, locator)?;
    if position > at.ledger_through {
        return Err(ConversationStoreError::InvalidReference(
            "canonical Tool source beyond captured cut".into(),
        ));
    }
    let assistant = tool_owner(connection, at, position, offset, known)?;
    let message = canonical_blocks::load(connection, position)?;
    let MessageBlock::Assistant(owner) = &message else {
        return Err(storage("canonical Tool owner is not an Assistant"));
    };
    let mut headers = Vec::new();
    let mut more = false;
    let mut remaining = 786_432usize - 1024;
    for (index, proposal) in
        canonical::tools::calls(owner).filter(|(index, _)| *index as u64 >= offset)
    {
        if headers.len() == limit {
            more = true;
            break;
        }
        let index = u32::try_from(index).map_err(|_| storage("Tool block index overflow"))?;
        let block = rustx_types::message::types::ContentBlockIndex::new(index);
        let call_id = (proposal.id.as_str().len() <= 256).then(|| proposal.id.clone());
        let tool_id = (proposal.tool_id.as_str().len() <= 256).then(|| proposal.tool_id.clone());
        let result_position = canonical::tools::result_position(connection, &owner.id, block)?;
        let result: Option<Vec<u8>> = if let Some(position) =
            result_position.filter(|position| *position <= at.ledger_through)
        {
            connection.query_row_cached(
                "SELECT header_json FROM ledger_entries WHERE message_ordinal=?1 AND position<=?2 AND (header_journal<=?3 OR conversation_id<>rustx_conversation_row())",
                params![position, seq_to_i64(at.read.transcript)?, seq_to_i64(at.read.journal)?],
                |row| row.get(0),
            ).optional().map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?.flatten()
        } else {
            None
        };
        if result
            .as_ref()
            .is_some_and(|bytes| bytes.len() > HEADER_ENCODED_MAX)
        {
            return Err(storage("oversized canonical Tool header"));
        }
        let call = block_header(
            connection,
            &at.read.conversation_id,
            position,
            &message,
            index as usize,
        )?;
        if call.kind != "tool_call" {
            return Err(storage("canonical Tool call block owner differs"));
        }
        let header = crate::observation::ToolAssociationHeader {
            block_index: rustx_types::message::types::ContentBlockIndex::new(index),
            call_id,
            tool_id,
            call,
            result: result
                .map(|bytes| {
                    serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string()))
                })
                .transpose()?,
        };
        let Some(encoded) = bounded_bytes(&header, remaining) else {
            more = true;
            break;
        };
        remaining -= encoded.len();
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
    Ok(crate::observation::ToolAssociationHeaderPage {
        cut: at.clone(),
        message_id: assistant.identity,
        locator: rustx_types::observation::content::CanonicalContentLocator::ByLedgerPosition {
            position,
        },
        total: assistant.tool_call_count,
        offset,
        headers,
        next_offset,
    })
}

pub fn tools_by_locator(
    connection: &Connection,
    conversation: &ConversationId,
    at: &ObservationReadCut,
    locator: &rustx_types::observation::content::CanonicalContentLocator,
    offset: u64,
    requested: usize,
) -> Result<crate::observation::ToolAssociationHeaderPage, ConversationStoreError> {
    validate(connection, conversation, at)?;
    tools_by_locator_at(connection, at, locator, offset, requested, None)
}

pub fn window(
    connection: &Connection,
    conversation: &ConversationId,
    at: &crate::reading::ConversationWindowAt,
    requested: usize,
) -> Result<crate::observation::ObservationWindow, ConversationStoreError> {
    let limit = limit(requested)?;
    let selected = super::reading::select_window(connection, conversation, at, limit)?;
    let mut captured = cut(connection, conversation)?;
    captured.ledger_through = selected.cut.ledger_through;
    captured.surface_revision = selected.cut.surface_revision;
    captured.transcript_total = selected.cut.transcript_total;
    captured.read = selected.cut;
    let upper = crate::TranscriptCursor::new(
        captured
            .read
            .transcript
            .checked_add(1)
            .ok_or(ConversationStoreError::SequenceExhausted)?,
    );
    let mut page = transcript(
        connection,
        conversation,
        &captured,
        Some(selected.before.map_or(upper, |before| before.min(upper))),
        limit,
    )?;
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
        return Err(ConversationStoreError::InvalidReference(
            "message is not readable at its native transcript position".into(),
        ));
    }
    if let Some(first) = page.headers.first() {
        let older: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM visible_transcript WHERE position<?1)",
                [seq_to_i64(first.cursor.get())?],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        page.next_cursor = older.then_some(first.cursor);
    }
    let newer_cursor = if let Some(last) = page.headers.last() {
        let newer: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM visible_transcript WHERE position>?1 AND position<=?2)",
                params![
                    seq_to_i64(last.cursor.get())?,
                    seq_to_i64(captured.read.transcript)?
                ],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        newer.then_some(last.cursor)
    } else {
        None
    };
    Ok(crate::observation::ObservationWindow {
        cut: captured,
        page,
        newer_cursor,
        target: selected.observed_target,
        target_cursor: selected.target_cursor,
    })
}

pub fn pending_page(
    connection: &Connection,
    conversation: &ConversationId,
    at: &crate::reading::ConversationReadCut,
    position: crate::observation::PendingPosition,
    page_limit: usize,
) -> Result<crate::observation::PendingHeaderPage, ConversationStoreError> {
    let page_limit = limit(page_limit)?;
    let actual = super::reading::cut(connection, conversation)?;
    if !at.reconstructible_from(&actual) {
        return Err(ConversationStoreError::ObservationCutExpired);
    }
    pending_headers(connection, at, position, page_limit)
}

pub(super) fn pending_headers(
    connection: &Connection,
    at: &crate::reading::ConversationReadCut,
    position: crate::observation::PendingPosition,
    page_limit: usize,
) -> Result<crate::observation::PendingHeaderPage, ConversationStoreError> {
    use crate::observation::PendingPosition;
    let conversation = &at.conversation_id;
    let (total, rows, next_offset) = match position {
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
        .collect::<Result<_, ConversationStoreError>>()?;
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
) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
    use rustx_types::observation::content::{CONTENT_READ_MAX_BYTES, CONTENT_SAFE_INTEGER_MAX};
    if offset > CONTENT_SAFE_INTEGER_MAX
        || sequence > CONTENT_SAFE_INTEGER_MAX
        || max_bytes == 0
        || max_bytes > CONTENT_READ_MAX_BYTES
    {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let actual = super::reading::cut(connection, conversation)?;
    if !at.reconstructible_from(&actual) {
        return Err(ConversationStoreError::ObservationCutExpired);
    }
    let item = if sequence <= at.pending_through {
        super::inbox::load_pending_exact(
            connection,
            crate::inbound::InboundSequence::new(sequence),
        )?
    } else {
        None
    }
    .ok_or_else(|| ConversationStoreError::InvalidReference("pending source expired".into()))?;
    let encoded = serde_json::to_vec(&rustx_types::observation::structural_json::encoded(
        &item.message,
    ))
    .map_err(|error| storage(format!("pending detail: {error}")))?;
    let readable_end = encoded.len() as u64;
    if offset > readable_end {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let end_offset = (offset + u64::from(max_bytes)).min(readable_end);
    let start = usize::try_from(offset).map_err(|_| ConversationStoreError::InvalidContentRange)?;
    let end =
        usize::try_from(end_offset).map_err(|_| ConversationStoreError::InvalidContentRange)?;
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
    call: &rustx_types::runtime::identity::ToolCallId,
    attempt: &rustx_types::runtime::identity::AttemptId,
    cut: &ObservationReadCut,
) -> Result<Option<rustx_types::message::types::ToolCallOccurrenceRef>, ConversationStoreError> {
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
        rustx_types::message::types::ToolCallOccurrenceRef::new(message, index)
    }))
}

/// Resolves canonical ownership at the same append transaction as the Tool fact.
pub fn tool_occurrence_receipt(
    connection: &Connection,
    event: &rustx_types::events::types::RuntimeEventEnvelope,
) -> Result<Option<rustx_types::events::types::ToolObservationOccurrence>, ConversationStoreError> {
    use rustx_types::events::types::RuntimeEvent;
    let call = match &event.event {
        RuntimeEvent::ToolCallRequested { tool_call_id, .. }
        | RuntimeEvent::ToolExecutionStarted { tool_call_id, .. }
        | RuntimeEvent::ToolExecutionProgress { tool_call_id, .. }
        | RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. }
        | RuntimeEvent::ToolExecutionFailed { tool_call_id, .. }
        | RuntimeEvent::ToolExecutionSettlementControlFailed { tool_call_id, .. } => tool_call_id,
        RuntimeEvent::ToolMessageCommitted { message_id, .. } => {
            let occurrence: Option<(u64,u32)> = connection.query_row_cached(
                "SELECT a.message_ordinal,json_extract(r.message_json,'$.occurrence.block_index')
                 FROM conversation_entries r JOIN conversation_entries a ON a.message_id=json_extract(r.message_json,'$.occurrence.assistant_message_id')
                 WHERE r.message_id=?1 AND json_extract(r.message_json,'$.role')='tool'", [message_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional().map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
            return occurrence
                .map(|(position, index)| {
                    occurrence_at(
                        connection,
                        position,
                        rustx_types::message::types::ContentBlockIndex::new(index),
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

pub fn committed_tool_occurrence(
    connection: &Connection,
    occurrence: &rustx_types::message::types::ToolCallOccurrenceRef,
) -> Result<Option<rustx_types::events::types::ToolObservationOccurrence>, ConversationStoreError> {
    let position = connection
        .query_row_cached(
            "SELECT message_ordinal FROM conversation_entries WHERE message_id=?1",
            [occurrence.assistant_message_id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    position
        .map(|position| occurrence_at(connection, position, occurrence.block_index))
        .transpose()
}

fn occurrence_at(
    connection: &Connection,
    ledger_position: u64,
    block_index: rustx_types::message::types::ContentBlockIndex,
) -> Result<rustx_types::events::types::ToolObservationOccurrence, ConversationStoreError> {
    let owner = canonical::tools::assistant(connection, ledger_position)?;
    let (tool_ordinal, _) = canonical::tools::call_at(&owner, block_index)?;
    Ok(rustx_types::events::types::ToolObservationOccurrence {
        tool_ordinal,
        ledger_position,
        block_index,
    })
}

/// Ordinary user messages in first-appearance order through a Surface revision.
pub fn surface_boundaries(
    connection: &Connection,
    through: rustx_conversation::SurfaceRevision,
    offset: u64,
    requested: usize,
) -> Result<crate::observation::SurfaceBoundaryHeaderPage, ConversationStoreError> {
    let limit = limit(requested)?;
    let actual: u64 = connection
        .query_row(
            "SELECT CASE WHEN ((record->>'$.surface_revision') IS NULL)!=((record->>'$.surface_generation') IS NULL) THEN NULL ELSE COALESCE((record->>'$.surface_revision'),0) END FROM conversations WHERE rowid=rustx_conversation_row()",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
        .unwrap_or(0);
    if through.get() > actual {
        return Err(ConversationStoreError::InvalidReference(
            "Surface boundary revision is newer than native head".into(),
        ));
    }
    let total: u64 = connection
        .query_row_cached(
            "SELECT COUNT(message_ordinal) FROM ledger_entries WHERE ordinary_user=1 AND message_ordinal<=?1",
            [through.get()],
            |row| row.get(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    if offset > total {
        return Err(ConversationStoreError::InvalidReference(
            "Surface boundary offset beyond native frontier".into(),
        ));
    }
    let mut statement = connection
        .prepare_cached(
            "SELECT m.message_ordinal, m.header_json FROM ledger_entries m
             WHERE m.ordinary_user=1 AND m.message_ordinal<=?1
             ORDER BY m.message_ordinal LIMIT ?2 OFFSET ?3",
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let rows = statement
        .query_map(params![through.get(), limit, offset], |row| {
            Ok((row.get::<_, u64>(0)?, row.get::<_, Vec<u8>>(1)?))
        })
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let mut boundaries = Vec::new();
    for row in rows {
        let (revision, bytes) = row.map_err(|error| storage(error.to_string()))?;
        if bytes.len() > HEADER_ENCODED_MAX {
            return Err(storage("oversized native Surface boundary header"));
        }
        boundaries.push(crate::observation::SurfaceBoundaryHeader {
            surface_revision: rustx_conversation::SurfaceRevision::new(revision),
            header: serde_json::from_slice(&bytes).map_err(|error| storage(error.to_string()))?,
        });
    }
    let next = offset
        .checked_add(boundaries.len() as u64)
        .ok_or(ConversationStoreError::SequenceExhausted)?;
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
    ) -> Result<Self, ConversationStoreError> {
        let actual = validate_actual(transaction, conversation, expected)?;
        Ok(Self {
            transaction,
            expected,
            actual,
            changes: transaction.total_changes(),
            states: Self::states(transaction)?,
        })
    }
    fn states(
        connection: &Connection,
    ) -> Result<(rusqlite::TransactionState, rusqlite::TransactionState), ConversationStoreError>
    {
        Ok((
            connection
                .transaction_state(Some("main"))
                .map_err(|error| storage(error.to_string()))?,
            connection
                .transaction_state(Some("temp"))
                .map_err(|error| storage(error.to_string()))?,
        ))
    }
    pub fn connection(&self) -> Result<&Connection, ConversationStoreError> {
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

impl PartialEq for TranscriptRowProof {
    fn eq(&self, other: &Self) -> bool {
        self.matches_descriptor(&TranscriptDescriptorSource {
            cursor: other.cursor,
            kind: &other.kind,
            identity: &other.identity,
            ledger: other.ledger,
            journal: other.journal,
            bytes: &other.bytes,
        }) && self.tools == other.tools
            && self.admitted_tools == other.admitted_tools
    }
}

impl TranscriptRowProof {
    #[must_use]
    pub fn matches_descriptor(&self, source: &TranscriptDescriptorSource<'_>) -> bool {
        self.cursor == source.cursor
            && self.kind == source.kind
            && self.identity == source.identity
            && self.ledger == source.ledger
            && self.journal == source.journal
            && self.bytes == source.bytes
    }
    #[must_use]
    pub fn descriptor(&self) -> std::sync::Arc<TranscriptDescriptor> {
        self.descriptor.clone()
    }
    #[must_use]
    pub fn cursor(&self) -> u64 {
        self.cursor
    }
    pub fn retained_bytes(&self) -> usize {
        self.bytes.len()
            + self.descriptor.retained_bytes
            + self.kind.len()
            + self.identity.len()
            + self
                .tools
                .as_ref()
                .map_or(0, super::observation_tools::PageProof::retained_bytes)
    }
}

#[cfg(test)]
#[path = "observation_source_read_tests.rs"]
mod source_read_tests;

#[cfg(any(test, feature = "test-hooks"))]
mod publication_header;

#[cfg(any(test, feature = "test-hooks"))]
pub use index::{PublicationHeader, message_header_bytes};
pub use store::response_identity_fields;

#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static PUBLICATION_CAPTURE_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0,0)) }; }

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static TOOL_OWNER_DECODE_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    static DISABLE_TOOL_OWNER_REUSE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
mod tool_owner_work_tests {
    use super::*;
    use crate::{CanonicalStore as _, ObservationStore as _};

    #[test]
    fn matching_validated_owner_avoids_redecoding_and_changed_source_is_checked() {
        let store =
            crate::sqlite::SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
        store.initialize(&[]).unwrap();
        let mut cut = store.observation_read_cut().unwrap();
        cut.ledger_through = 1;
        cut.read.journal = 1;
        let header = MessageHeader {
            input_id: None,
            inbound: None,
            deliveries: None,
            tool_calls: Vec::new(),
            transcript_cursor: None,
            identity: Some(rustx_types::runtime::identity::MessageId::new("owner")),
            locator: None,
            ledger_position: Some(1),
            role: "assistant".into(),
            source_label: None,
            peer: None,
            agent_id: None,
            opening_prompt: false,
            human_activity_at: None,
            opening_preview: Some("escaped \" text".into()),
            has_text_preview: false,
            kind: "assistant".into(),
            block_count: 1,
            tool_call_count: 1,
            display: None,
            content: Vec::new(),
            collections: Vec::new(),
            deferred: false,
        };
        let bytes = serde_json::to_vec(&header).unwrap();
        let known = ToolOwner::from_header(&header);
        let connection = Connection::open_in_memory().unwrap();
        super::super::schema::ConversationScope::install(&connection).unwrap();
        connection.execute_batch("CREATE TABLE entries(message_ordinal INTEGER, header_journal INTEGER, header_json BLOB); CREATE VIEW ledger_entries AS SELECT 0 AS conversation_id, * FROM entries;").unwrap();
        connection
            .execute("INSERT INTO entries VALUES(1, 1, ?1)", [&bytes])
            .unwrap();

        TOOL_OWNER_DECODE_WORK.with(|work| work.set((0, 0)));
        crate::sqlite::query_work::capture(&connection);
        let baseline = tool_owner(&connection, &cut, 1, 0, None).unwrap();
        let baseline_sql = crate::sqlite::query_work::finish(&connection);
        let baseline_work = TOOL_OWNER_DECODE_WORK.with(|work| work.replace((0, 0)));
        crate::sqlite::query_work::capture(&connection);
        let reused = tool_owner(&connection, &cut, 1, 0, Some((&bytes, &known))).unwrap();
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
        assert!(tool_owner(&connection, &cut, 1, 0, Some((&bytes, &known))).is_err());
        assert_eq!(
            TOOL_OWNER_DECODE_WORK.with(|work| work.replace((0, 0))),
            (1, 1)
        );
        connection
            .execute(
                "UPDATE entries SET message_ordinal=2, header_json=?1",
                [&bytes],
            )
            .unwrap();
        assert!(tool_owner(&connection, &cut, 1, 0, Some((&bytes, &known))).is_err());
    }

    #[test]
    fn checkpoint_head_work_preserves_sql_and_reuses_tool_owner() {
        use crate::ConversationStore as _;
        use crate::sqlite::test_support::derived_enrichment_proposal;
        use crate::sqlite::test_support::{envelope, store};
        use crate::sqlite::test_support::{response_complete, response_message, response_start};
        use rustx_types::events::types::RuntimeEvent;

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
            assert_eq!(before_sql, after_sql);
            assert_eq!(after_decode, (0, 0));
            assert_eq!(before_decode.0, usize::from(tool));
            println!(
                "tool={tool}: owner decode before={before_decode:?} after={after_decode:?}; SQL (statements, VM steps, rows) before={before_sql:?} after={after_sql:?}"
            );
        }
    }
}

//! Small messages keep their canonical body once. Large messages need a separate
//! header so that paging the transcript never brings in their payloads.

#[cfg(test)]
mod tests;

use super::{cut, has_text_preview, identity, kind, message_locator};
use crate::observation::capture::Capture;
use crate::observation::transcript::{ViewInboundReceipt, ViewTranscriptEntry};
use crate::observation::{HEADER_ENCODED_MAX, HEADER_PAGE_MAX, MessageHeader, TranscriptHeader};
use crate::sqlite::statements::FixedStatements;
use crate::sqlite::{Connection, StoreError, Transaction, params, storage};
use rustx_identity::ConversationId;
use rustx_observation::bounded::bounded_bytes;
use rustx_transcript::message::types::{InboundKind, MessageBlock};

#[allow(clippy::too_many_arguments)]
fn append_message_metadata(
    connection: &Connection,
    conversation: &ConversationId,
    message: &MessageBlock,
    count: usize,
    position: Option<u64>,
    semantic_fits: bool,
    capture: &mut Capture,
    raw: Option<&std::collections::BTreeMap<u32, String>>,
) -> Result<bool, StoreError> {
    use rustx_observation::content::CanonicalContentComponent::{
        BlockMetadata, MessageMetadata, Payload,
    };
    use rustx_observation::content::ContentRepresentation::{BinaryBytes, CanonicalJsonV1};
    let Some(position) = position else {
        return Ok(false);
    };
    let locator = message_locator(message.id(), position);
    let mut fields = crate::sqlite::content::MessageFields::from_message(
        connection,
        conversation,
        &locator,
        position,
        message,
        raw,
    );
    canonical_bindings(&mut fields, capture)?;
    let mut bind = |reference, path: Vec<String>, deferred| {
        capture.content.push(
            crate::observation::cut::ContentBinding {
                source_path: None,
                path,
                content_ref: std::sync::Arc::new(reference),
                deferred,
            }
            .into(),
        );
    };
    let mut metadata_deferred = false;
    if let Some(reference) = fields.descriptor(MessageMetadata, 0, CanonicalJsonV1)? {
        metadata_deferred = !semantic_fits || reference.readable_end > 1024;
        bind(reference, vec!["display".into()], metadata_deferred);
    }
    for index in 0..count.min(HEADER_PAGE_MAX) {
        let block = u32::try_from(index).map_err(|_| storage("canonical block index exhausted"))?;
        let path = || {
            let mut path = vec!["display".into()];
            if matches!(message, MessageBlock::Tool(_)) {
                path.push("result".into());
            }
            path.extend(["content".into(), index.to_string()]);
            path
        };
        if let Some(reference) = fields.descriptor(Payload, block, BinaryBytes)? {
            let mut path = path();
            path.push("binary".into());
            bind(reference, path, true);
        }
        if let Some(reference) = fields.descriptor(BlockMetadata, block, CanonicalJsonV1)?
            && reference.readable_end > 1024
        {
            metadata_deferred = true;
            bind(reference, path(), true);
        }
    }
    Ok(metadata_deferred)
}

#[must_use]
pub fn message_source_label(message: &MessageBlock) -> Option<String> {
    match message {
        MessageBlock::User(user) => Some(
            match user.source {
                rustx_transcript::message::types::UserSource::Human => "human",
                rustx_transcript::message::types::UserSource::Agent { .. } => "agent",
                rustx_transcript::message::types::UserSource::Session { .. } => "session",
                rustx_transcript::message::types::UserSource::Fleet => "fleet",
                rustx_transcript::message::types::UserSource::ExternalSystem => "external_system",
                rustx_transcript::message::types::UserSource::Runtime => "runtime",
                rustx_transcript::message::types::UserSource::Extension { .. } => {
                    "certified_extension"
                }
            }
            .into(),
        ),
        _ => None,
    }
}

#[must_use]
pub fn tool_call_count(message: &MessageBlock) -> u64 {
    match message {
        MessageBlock::Assistant(value) => value
            .content
            .iter()
            .filter(|block| {
                matches!(
                    block,
                    rustx_transcript::message::types::AssistantContentBlock::ToolCall(_)
                )
            })
            .count() as u64,
        _ => 0,
    }
}

struct CapturedMessageHeader {
    header: MessageHeader,
    inline: bool,
    bytes: Option<Vec<u8>>,
}

#[derive(Clone, Copy)]
pub enum Adoption<'a> {
    Live(&'a crate::PendingInboundItem),
    Inherited(ViewInboundReceipt),
    Committed(Option<&'a str>, Option<ViewInboundReceipt>),
}

fn origin(adopting: Option<Adoption<'_>>) -> (Option<String>, Option<ViewInboundReceipt>) {
    match adopting {
        None => (None, None),
        Some(Adoption::Inherited(receipt)) => (None, Some(receipt)),
        Some(Adoption::Committed(input, inbound)) => (input.map(str::to_owned), inbound),
        Some(Adoption::Live(item)) => {
            let input =
                if item.message.source == rustx_transcript::message::types::UserSource::Human {
                    crate::observation::app_server_input_id(item.correlation.as_deref())
                } else {
                    None
                };
            let inbound = item.delivery.as_ref().map(|delivery| ViewInboundReceipt {
                trigger: delivery.trigger,
                followup: item.message.kind == InboundKind::QueuedMessage,
            });
            (input, inbound)
        }
    }
}
fn opening_prompt(message: &MessageBlock, has_text: bool) -> bool {
    use rustx_transcript::message::types::UserSource;
    has_text
        && matches!(message, MessageBlock::User(user)
        if user.kind == InboundKind::Message && matches!(user.source, UserSource::Human | UserSource::Agent { .. }))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct InlineSource {
    inline_bytes: usize,
    preserve_admission: bool,
    ledger_position: u64,
    transcript_cursor: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
    identity: Option<rustx_identity::MessageId>,
    role: String,
    block_count: u64,
    tool_call_count: u64,
    has_text_preview: bool,
    opening_prompt: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    inbound: Option<ViewInboundReceipt>,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum StoredSource {
    Inline(InlineSource),
    Indexed(Box<MessageHeader>),
}

pub(super) fn page_message(
    connection: &Connection,
    bytes: &[u8],
    scope: &ConversationId,
    record: Option<&str>,
) -> Result<MessageHeader, StoreError> {
    Ok(
        render(connection, bytes, scope, record.map(InlineBody::Record))?
            .0
            .descriptor,
    )
}

#[derive(serde::Deserialize)]
struct InlineRecord<'a> {
    #[serde(borrow)]
    message: &'a serde_json::value::RawValue,
    tool_result: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    raw_tool_arguments: std::collections::BTreeMap<u32, String>,
}

pub(super) fn inline_result(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> rusqlite::Result<Option<String>> {
    let value = row.get_ref(index)?;
    match value {
        rusqlite::types::ValueRef::Text(bytes)
            if bytes.len() <= crate::sqlite::content::pages::INLINE =>
        {
            row.get(index)
        }
        _ => Ok(None),
    }
}

pub(super) enum InlineBody<'a> {
    Record(&'a str),
    Resolved(&'a str),
}

pub(super) fn render(
    connection: &Connection,
    bytes: &[u8],
    scope: &ConversationId,
    body: Option<InlineBody<'_>>,
) -> Result<(PreparedMessage, Option<super::ToolSource<'static>>), StoreError> {
    if bytes.len() > HEADER_ENCODED_MAX {
        return Err(storage("oversized native message header"));
    }
    let source: StoredSource = serde_json::from_slice(bytes).map_err(|e| storage(e.to_string()))?;
    let source = match source {
        StoredSource::Indexed(header) => {
            return Ok((
                PreparedMessage {
                    descriptor: *header,
                    tool: None,
                },
                None,
            ));
        }
        StoredSource::Inline(source) => source,
    };
    if source.inline_bytes > crate::sqlite::content::pages::INLINE {
        return Err(storage("oversized inline source"));
    }
    let summary = matches!(body, Some(InlineBody::Resolved(_)));
    let (message, raw) = match body.ok_or_else(|| storage("inline canonical source missing"))? {
        InlineBody::Resolved(json) => (crate::sqlite::decode(json, "inline Tool result")?, None),
        InlineBody::Record(json) => {
            let record: InlineRecord =
                serde_json::from_str(json).map_err(|e| storage(e.to_string()))?;
            let message: MessageBlock = if record.tool_result.is_some() {
                let json = connection
                    .query_row_cached(
                        "SELECT resolved_message_json FROM canonical_messages
             WHERE message_ordinal=?1 AND tool_result_position IS NOT NULL",
                        [source.ledger_position],
                        |row| inline_result(row, 0),
                    )
                    .map_err(|error| {
                        crate::sqlite::sqlite_error(&error, "read inline Tool result")
                    })?
                    .ok_or_else(|| storage("unavailable inline Tool result"))?;
                crate::sqlite::decode(&json, "inline Tool result")?
            } else {
                crate::sqlite::decode(record.message.get(), "inline canonical message")?
            };
            (message, Some(record.raw_tool_arguments))
        }
    };
    if source
        .identity
        .as_ref()
        .is_some_and(|id| id != message.id())
        || source.role != kind(&message).0
    {
        return Err(storage("inline canonical source mismatch"));
    }
    let capture = capture_message_header(
        connection,
        scope,
        &message,
        Some(source.ledger_position),
        source.transcript_cursor,
        Some(Adoption::Committed(
            source.input_id.as_deref(),
            source.inbound,
        )),
        raw.as_ref(),
    )?;
    let rendered = PreparedMessage {
        descriptor: capture.encode(source.preserve_admission)?.0,
        tool: if summary { tool_result(&message) } else { None },
    };
    let owner = (rendered.descriptor.tool_call_count != 0)
        .then(|| super::ToolSource::Stored(Box::new(message), raw));
    Ok((rendered, owner))
}

fn tool_result(message: &MessageBlock) -> Option<Box<crate::observation::NativeToolResultHeader>> {
    let MessageBlock::Tool(tool) = message else {
        return None;
    };
    Some(Box::new(crate::sqlite::observation_tools::result_header(
        &tool.result,
    )))
}

#[derive(Debug)]
pub(in crate::sqlite) struct PreparedMessage {
    pub descriptor: MessageHeader,
    pub tool: Option<Box<crate::observation::NativeToolResultHeader>>,
}

#[derive(Debug)]
pub(in crate::sqlite) struct MessageLayout {
    pub prepared: Option<PreparedMessage>,
    pub header: Vec<u8>,
    pub result: Option<Vec<u8>>,
}
#[allow(clippy::too_many_arguments)]
pub(in crate::sqlite) fn prepare_message(
    connection: &Connection,
    conversation: &ConversationId,
    message: &MessageBlock,
    position: Option<u64>,
    transcript_cursor: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
    adopting: Option<Adoption<'_>>,
    preserve_admission: bool,
    observed: bool,
    inline: Option<usize>,
    raw: Option<&std::collections::BTreeMap<u32, String>>,
) -> Result<MessageLayout, StoreError> {
    if let (Some(ledger_position), Some(inline_bytes)) = (position, inline) {
        let (input_id, inbound) = origin(adopting);
        let (role, _, blocks) = kind(message);
        let has_text_preview = has_text_preview(message);
        let source = InlineSource {
            inline_bytes,
            preserve_admission,
            ledger_position,
            transcript_cursor,
            identity: (message.id().as_str().len() <= 256).then(|| message.id().clone()),
            role: role.into(),
            block_count: blocks as u64,
            tool_call_count: tool_call_count(message),
            opening_prompt: opening_prompt(message, has_text_preview),
            has_text_preview,
            input_id,
            inbound,
        };
        let header = bounded_bytes(&source, HEADER_ENCODED_MAX)
            .ok_or_else(|| storage("inline source too large"))?;
        let prepared = if observed {
            let captured = capture_message_header(
                connection,
                conversation,
                message,
                position,
                transcript_cursor,
                adopting,
                raw,
            )?;
            Some(PreparedMessage {
                descriptor: captured.encode(preserve_admission)?.0,
                tool: tool_result(message),
            })
        } else {
            None
        };
        return Ok(MessageLayout {
            header,
            prepared,
            result: None,
        });
    }
    let tool = tool_result(message);
    let result = tool
        .as_ref()
        .map(|tool| {
            bounded_bytes(tool, HEADER_ENCODED_MAX)
                .ok_or_else(|| storage("native Tool result summary exceeds header budget"))
        })
        .transpose()?;
    let captured = capture_message_header(
        connection,
        conversation,
        message,
        position,
        transcript_cursor,
        adopting,
        raw,
    )?;
    let (descriptor, bytes) = captured.encode(preserve_admission)?;
    Ok(MessageLayout {
        prepared: Some(PreparedMessage { descriptor, tool }),
        header: bytes,
        result,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn index_message_capture(
    connection: &Connection,
    conversation: &ConversationId,
    message: &MessageBlock,
    position: Option<u64>,
    transcript_cursor: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
    adopting: Option<Adoption<'_>>,
    preserve_admission: bool,
    inline: Option<usize>,
) -> Result<(), StoreError> {
    let MessageLayout {
        header: bytes,
        result,
        ..
    } = prepare_message(
        connection,
        conversation,
        message,
        position,
        transcript_cursor,
        adopting,
        preserve_admission,
        false,
        inline,
        None,
    )?;
    connection.execute_cached(
        "UPDATE entries SET header_json=?2,tool_result_json=?3,header_journal=CASE WHEN header_json IS NULL THEN coalesce(wire_sequence,(SELECT (record->>'$.event_seq')+?4 FROM conversations WHERE rowid=rustx_conversation_row())) ELSE header_journal END WHERE conversation_id=rustx_conversation_row() AND message_id=?1",
        params![message.id().as_str(), bytes, result, matches!(adopting, Some(Adoption::Live(_)))],
    ).map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    Ok(())
}

impl CapturedMessageHeader {
    fn encode(self, preserve_admission: bool) -> Result<(MessageHeader, Vec<u8>), StoreError> {
        let Self {
            mut header, bytes, ..
        } = self;
        if let Some(bytes) = bytes
            && (header.display.is_some() || header.block_count == 0)
        {
            return Ok((header, bytes));
        }
        if preserve_admission && let Some(cursor) = header.transcript_cursor.take() {
            let admitted = bounded_bytes(&header, HEADER_ENCODED_MAX).is_some();
            header.transcript_cursor = Some(cursor);
            if admitted
                && let Ok(bytes) = serde_json::to_vec(&header)
                && bytes.len() <= HEADER_ENCODED_MAX
            {
                ensure_message_header_renderable(&header)?;
                return Ok((header, bytes));
            }
        }
        let bytes = message_header_bytes(&mut header)?;
        Ok((header, bytes))
    }
}

fn capture_message_header(
    connection: &Connection,
    conversation: &ConversationId,
    message: &MessageBlock,
    position: Option<u64>,
    transcript_cursor: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
    adopting: Option<Adoption<'_>>,
    raw: Option<&std::collections::BTreeMap<u32, String>>,
) -> Result<CapturedMessageHeader, StoreError> {
    #[cfg(test)]
    crate::sqlite::query_work::display(|work| work.messages += 1);
    let captured = captured_message_header(
        connection,
        conversation,
        message,
        position,
        transcript_cursor,
        adopting,
        raw,
        false,
    )?;
    if captured.inline && captured.bytes.is_none() {
        return captured_message_header(
            connection,
            conversation,
            message,
            position,
            transcript_cursor,
            adopting,
            raw,
            true,
        );
    }
    Ok(captured)
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn captured_message_header(
    connection: &Connection,
    conversation: &ConversationId,
    message: &MessageBlock,
    position: Option<u64>,
    transcript_cursor: Option<rustx_transcript::durable::canonical::TranscriptCursor>,
    adopting: Option<Adoption<'_>>,
    raw: Option<&std::collections::BTreeMap<u32, String>>,
    out_of_line: bool,
) -> Result<CapturedMessageHeader, StoreError> {
    let (role, kind, count) = kind(message);
    let mut capture = Capture::new(1);
    let semantic_fits = match message {
        MessageBlock::User(value) => {
            bounded_bytes(&value.kind, 1024).is_some()
                && bounded_bytes(&value.source, 1024).is_some()
        }
        _ => true,
    };
    let mut inline = false;
    let display = (semantic_fits && message.id().as_str().len() <= 256).then(|| {
        if out_of_line {
            capture.message_out_of_line(message, conversation, &["display".into()])
        } else {
            let (value, captured_inline) =
                capture.message_capture(message, conversation, &["display".into()]);
            inline = captured_inline;
            value
        }
    });
    if display.is_none() && count > 0 {
        capture.frontier("display/content", count as u64, 0, Some(0));
    }
    if let Some(position) = position {
        if display.is_none()
            && let MessageBlock::Tool(tool) = message
            && !crate::observation::tool::inline_todo_effects(&tool.result)
        {
            capture.defer_todo_effects(
                conversation,
                message_locator(message.id(), position),
                &["display".into()],
            );
        }
        for frontier in &mut capture.collections {
            if frontier.domain == "display/content" {
                frontier.domain = format!("messages.ledger:{position}.blocks");
            }
        }
    }
    let payload_deferred = !capture.content.is_empty();
    if position.is_none() {
        capture.content.clear();
    }
    let metadata_deferred = append_message_metadata(
        connection,
        conversation,
        message,
        count,
        position,
        semantic_fits,
        &mut capture,
        raw,
    )?;
    let deferred = !semantic_fits
        || payload_deferred
        || metadata_deferred
        || message.id().as_str().len() > 256;
    let (input_id, inbound) = origin(adopting);
    let has_text_preview = has_text_preview(message);
    let mut header = MessageHeader {
        input_id,
        inbound,
        deliveries: if let (Some(position), MessageBlock::Tool(tool)) = (position, message) {
            crate::sqlite::observation_delivery::committed(tool)
                .then(|| {
                    crate::sqlite::observation_delivery::tool_head(
                        position,
                        &tool.result.deliveries,
                    )
                })
                .transpose()?
        } else {
            None
        },
        tool_calls: Vec::new(),
        transcript_cursor,
        identity: (message.id().as_str().len() <= 256).then(|| message.id().clone()),
        locator: position.map(|position| {
            rustx_observation::content::CanonicalContentLocator::ByLedgerPosition { position }
        }),
        ledger_position: position,
        role: role.into(),
        source_label: message_source_label(message),
        peer: match message {
            MessageBlock::User(rustx_transcript::message::types::UserMessageBlock {
                source: rustx_transcript::message::types::UserSource::Session { session_id, name },
                ..
            }) => Some(crate::observation::transcript::ViewPeer {
                session_id: session_id.clone(),
                name: name.clone(),
            }),
            _ => None,
        },
        agent_id: match message {
            MessageBlock::User(user) => match &user.source {
                rustx_transcript::message::types::UserSource::Agent { agent_id }
                    if agent_id.as_str().len() <= 256 =>
                {
                    Some(agent_id.clone())
                }
                _ => None,
            },
            _ => None,
        },
        human_activity_at: match message {
            MessageBlock::User(user)
                if user.kind == InboundKind::Message
                    && matches!(
                        user.source,
                        rustx_transcript::message::types::UserSource::Human
                    ) =>
            {
                user.timestamp
            }
            _ => None,
        },
        has_text_preview,
        opening_prompt: opening_prompt(message, has_text_preview),
        kind: kind.into(),
        block_count: count as u64,
        tool_call_count: tool_call_count(message),
        display: (message.id().as_str().len() <= 256)
            .then_some(display)
            .flatten(),
        content: capture
            .content
            .into_iter()
            .map(crate::observation::metadata::MetadataFragment::into_owned)
            .collect(),
        collections: capture.collections,
        deferred,
    };
    if let Some(head) = &header.deliveries {
        header
            .collections
            .push(crate::observation::delivery::frontier(head));
    }
    let bytes = bounded_bytes(&header, HEADER_ENCODED_MAX);
    Ok(CapturedMessageHeader {
        header,
        inline,
        bytes,
    })
}

pub(super) fn pending_message_header(
    connection: &Connection,
    conversation: &ConversationId,
    message: rustx_transcript::message::types::UserMessageBlock,
) -> Result<MessageHeader, StoreError> {
    let mut source = MessageBlock::User(message);
    let CapturedMessageHeader {
        mut header, bytes, ..
    } = capture_message_header(connection, conversation, &source, None, None, None, None)?;
    if bytes.is_none() {
        message_header_bytes(&mut header)?;
    } else {
        ensure_message_header_renderable(&header)?;
    }
    if header.display.is_none()
        && let MessageBlock::User(user) = &mut source
    {
        user.content.clear();
        if bounded_bytes(&source, crate::observation::bounded::CHECKPOINT_ITEM_BYTES).is_some() {
            header.display = Some(source);
            header.deferred = true;
        }
    }
    Ok(header)
}

#[cfg(test)]
pub fn index_message(
    connection: &Connection,
    message: &MessageBlock,
    position: Option<u64>,
) -> Result<(), StoreError> {
    let cursor = crate::sqlite::canonical::ledger::load_transcript_reference(
        connection,
        "message",
        message.id().as_str(),
    )?;
    index_message_capture(
        connection,
        &identity(connection)?,
        message,
        position,
        cursor,
        None,
        false,
        crate::observation::bounded::encoded_len_admitted(
            message,
            crate::sqlite::content::pages::INLINE,
        ),
    )
}

fn message_blocks_domain(header: &MessageHeader) -> String {
    header.ledger_position.map_or_else(
        || "display/content".to_owned(),
        |position| format!("messages.ledger:{position}.blocks"),
    )
}

fn message_header_renderable(header: &MessageHeader) -> bool {
    header.display.is_some()
        || header.block_count == 0
        || header
            .collections
            .iter()
            .any(|frontier| frontier.domain == message_blocks_domain(header))
}

fn ensure_message_header_renderable(header: &MessageHeader) -> Result<(), StoreError> {
    if message_header_renderable(header) {
        Ok(())
    } else {
        Err(storage("native message header has no renderable body"))
    }
}

fn install_message_blocks_frontier(header: &mut MessageHeader) {
    if header.display.is_some() || header.block_count == 0 {
        return;
    }
    let domain = message_blocks_domain(header);
    let frontier = crate::observation::cut::CollectionFrontier {
        domain,
        revision: 1,
        total: header.block_count,
        loaded: 0,
        next_offset: Some(0),
    };
    if let Some(existing) = header
        .collections
        .iter_mut()
        .find(|existing| existing.domain == frontier.domain)
    {
        *existing = frontier;
        return;
    }
    header.collections.push(frontier);
}

fn message_header_bytes(header: &mut MessageHeader) -> Result<Vec<u8>, StoreError> {
    loop {
        install_message_blocks_frontier(header);
        if let Some(bytes) = bounded_bytes(&header, HEADER_ENCODED_MAX) {
            return Ok(bytes);
        }
        header.deferred = true;
        if header.display.take().is_some() {
            for binding in &mut header.content {
                if matches!(
                    &binding.content_ref.source,
                    rustx_observation::content::ContentSource::CanonicalMessageBlock {
                        component:
                            rustx_observation::content::CanonicalContentComponent::MessageMetadata,
                        ..
                    }
                ) {
                    binding.deferred = true;
                }
            }
            continue;
        }
        if let Some(head) = header.deliveries.as_mut() {
            if head.items.iter().any(|item| item.file.is_some()) {
                for item in &mut head.items {
                    item.file = None;
                    item.metadata_deferred = true;
                }
                continue;
            }
            if let Some(item) = head.items.pop() {
                head.next_offset = Some(item.index);
                if let Some(frontier) = header
                    .collections
                    .iter_mut()
                    .find(|frontier| frontier.domain == head.domain)
                {
                    *frontier = crate::observation::delivery::frontier(head);
                }
                continue;
            }
        }
        let old = header.content.len();
        header.content.retain(|binding| {
            use rustx_observation::content::{CanonicalContentComponent, ContentSource};
            matches!(
                &binding.content_ref.source,
                ContentSource::CanonicalMessageBlock {
                    component: CanonicalContentComponent::MessageMetadata
                        | CanonicalContentComponent::TodoEffects,
                    ..
                }
            )
        });
        if header.content.len() != old {
            continue;
        }
        if let Some(position) = header.ledger_position {
            let blocks = format!("messages.ledger:{position}.blocks");
            let tools = format!("messages.ledger:{position}.tools");
            let mut essential = vec![
                crate::observation::cut::CollectionFrontier {
                    domain: blocks,
                    revision: 1,
                    total: header.block_count,
                    loaded: 0,
                    next_offset: (header.block_count > 0).then_some(0),
                },
                crate::observation::cut::CollectionFrontier {
                    domain: tools,
                    revision: 1,
                    total: header.tool_call_count,
                    loaded: 0,
                    next_offset: (header.tool_call_count > 0).then_some(0),
                },
            ];
            if let Some(head) = &header.deliveries {
                essential.push(crate::observation::delivery::frontier(head));
            }
            if header.collections != essential {
                header.collections = essential;
                continue;
            }
        }
        return Err(storage(
            "native message identity exceeds finite descriptor budget",
        ));
    }
}

fn entry_header(
    connection: &Connection,
    kind: &str,
    id: &str,
    entry: &ViewTranscriptEntry,
) -> Result<TranscriptHeader, StoreError> {
    let conversation = identity(connection)?;
    let mut capture = Capture::new(1);
    let display = capture.transcript_entry(entry, &conversation, &["display".into()]);
    let deferred = display.is_none() || !capture.content.is_empty();
    let header = TranscriptHeader {
        tool_calls: Vec::new(),
        cursor: entry.cursor.into(),
        reference_kind: kind.into(),
        reference_id: if id.len() <= 256 {
            id.into()
        } else {
            format!("transcript:{}", entry.cursor.get())
        },
        message: None,
        display,
        content: capture
            .content
            .into_iter()
            .map(crate::observation::metadata::MetadataFragment::into_owned)
            .collect(),
        collections: capture.collections,
        deferred,
    };
    Ok(header)
}

fn transcript_header_bytes(mut header: TranscriptHeader) -> Result<Vec<u8>, StoreError> {
    loop {
        if let Some(bytes) = bounded_bytes(&header, HEADER_ENCODED_MAX) {
            return Ok(bytes);
        }
        header.deferred = true;
        if header.display.take().is_some() {
            continue;
        }
        if header.content.pop().is_some() {
            continue;
        }
        if header.collections.pop().is_some() {
            continue;
        }
        return Err(storage(
            "native transcript identity exceeds finite descriptor budget",
        ));
    }
}

pub fn store_transcript_header(
    connection: &Connection,
    kind: &str,
    header: TranscriptHeader,
) -> Result<(), StoreError> {
    let header_cursor = header.cursor;
    let bytes = transcript_header_bytes(header)?;
    connection
        .execute_cached(
            "UPDATE entries SET header_json=?3 WHERE conversation_id=rustx_conversation_row() AND id=?1 AND transcript_kind=?2",
            params![header_cursor.get(), kind, bytes],
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    Ok(())
}

/// Prepare the descriptor before the event INSERT while its reserved position
/// remains private to this write transaction.
pub fn prepare_native_event_header(
    transaction: &Transaction<'_>,
    kind: &str,
    event: &rustx_events::types::RuntimeEventEnvelope,
    cursor: rustx_transcript::durable::canonical::TranscriptCursor,
) -> Result<Vec<u8>, StoreError> {
    let header = if kind == "attempt_terminal" {
        let process =
            crate::sqlite::observation_members::pending_process_view(transaction, cursor, event)?
                .ok_or_else(|| storage("native terminal process unavailable"))?;
        terminal_header(kind, event, cursor, process)
    } else {
        other_native_header(transaction, kind, event, cursor)?
    };
    transcript_header_bytes(header)
}

fn terminal_header(
    kind: &str,
    event: &rustx_events::types::RuntimeEventEnvelope,
    cursor: rustx_transcript::durable::canonical::TranscriptCursor,
    process: crate::observation::turn::TurnProcessView,
) -> TranscriptHeader {
    TranscriptHeader {
        tool_calls: Vec::new(),
        cursor,
        reference_kind: kind.into(),
        reference_id: if event.event_id.as_str().len() <= 256 {
            event.event_id.to_string()
        } else {
            format!("transcript:{}", cursor.get())
        },
        message: None,
        display: Some(crate::observation::transcript::ViewTranscriptEntry {
            input_id: None,
            inbound: None,
            cursor: crate::observation::transcript::ViewTranscriptCursor::new(cursor.get()),
            item: crate::observation::transcript::ViewTranscriptItem::AttemptTerminal {
                turn: process,
            },
            tool_calls: Vec::new(),
            turn_process: None,
            completed_response: None,
            response_pending: false,
        }),
        content: Vec::new(),
        collections: Vec::new(),
        deferred: false,
    }
}

fn other_native_header(
    connection: &Connection,
    kind: &str,
    event: &rustx_events::types::RuntimeEventEnvelope,
    cursor: rustx_transcript::durable::canonical::TranscriptCursor,
) -> Result<TranscriptHeader, StoreError> {
    let Some(event_copy) = crate::observation::bounded::bounded_clone(event, HEADER_ENCODED_MAX)
    else {
        return Ok(TranscriptHeader {
            tool_calls: Vec::new(),
            cursor,
            reference_kind: kind.into(),
            reference_id: if event.event_id.as_str().len() <= 256 {
                event.event_id.to_string()
            } else {
                format!("transcript:{}", cursor.get())
            },
            message: None,
            display: None,
            content: Vec::new(),
            collections: Vec::new(),
            deferred: true,
        });
    };
    let item = match &event.event {
        rustx_events::types::RuntimeEvent::InteractionRequested { .. } => {
            crate::TranscriptItem::InteractionRequested { event: event_copy }
        }
        rustx_events::types::RuntimeEvent::InteractionSettled { .. } => {
            crate::TranscriptItem::InteractionSettled { event: event_copy }
        }
        rustx_events::types::RuntimeEvent::WorkflowDeliveryCommitted { .. } => {
            crate::TranscriptItem::WorkflowDelivery { event: event_copy }
        }
        rustx_events::types::RuntimeEvent::ConfigurationApplied { .. } => {
            crate::TranscriptItem::ConfigurationApplied { event: event_copy }
        }
        _ => crate::TranscriptItem::AttemptTerminal { event: event_copy },
    };
    item_header(connection, kind, event.event_id.as_str(), item, cursor)
}

fn item_header(
    connection: &Connection,
    kind: &str,
    id: &str,
    item: crate::TranscriptItem,
    cursor: rustx_transcript::durable::canonical::TranscriptCursor,
) -> Result<TranscriptHeader, StoreError> {
    let page = crate::TranscriptPage {
        inherited_through: rustx_transcript::durable::canonical::TranscriptCursor::new(0),
        entries: vec![crate::TranscriptEntry {
            cursor,
            item,
            tool_calls: Vec::new(),
        }],
        next_cursor: None,
    };
    let view = crate::observation::transcript::transcript_page_view(page).map_err(storage)?;
    let entry = view
        .entries
        .into_iter()
        .next()
        .ok_or_else(|| storage("native transcript descriptor absent"))?;
    entry_header(connection, kind, id, &entry)
}

pub fn index_item(
    transaction: &Transaction<'_>,
    kind: &str,
    id: &str,
    item: crate::TranscriptItem,
    cursor: rustx_transcript::durable::canonical::TranscriptCursor,
) -> Result<(), StoreError> {
    if kind == "inherited_turn" {
        let ordinal = id
            .parse::<u64>()
            .map_err(|_| storage("invalid original turn ordinal"))?;
        let conversation: String = transaction
            .query_row_cached("SELECT rustx_conversation()", [], |row| row.get(0))
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let cut = cut(transaction, &ConversationId::new(conversation))?;
        let process = crate::sqlite::observation_members::inherited_process(
            transaction,
            &cut,
            ordinal,
            cursor,
        )?
        .ok_or_else(|| storage("inherited terminal process unavailable"))?;
        return store_transcript_header(
            transaction,
            kind,
            TranscriptHeader {
                tool_calls: Vec::new(),
                cursor,
                reference_kind: kind.into(),
                reference_id: id.into(),
                message: None,
                display: Some(crate::observation::transcript::ViewTranscriptEntry {
                    input_id: None,
                    inbound: None,
                    cursor: crate::observation::transcript::ViewTranscriptCursor::new(cursor.get()),
                    item: crate::observation::transcript::ViewTranscriptItem::AttemptTerminal {
                        turn: process,
                    },
                    tool_calls: Vec::new(),
                    turn_process: None,
                    completed_response: None,
                    response_pending: false,
                }),
                content: Vec::new(),
                collections: Vec::new(),
                deferred: false,
            },
        );
    }
    let header = item_header(transaction, kind, id, item, cursor)?;
    store_transcript_header(transaction, kind, header)
}

#[cfg(test)]
pub(crate) fn take_publication_captures() -> usize {
    crate::sqlite::query_work::display(|work| std::mem::take(&mut work.messages))
}

fn canonical_bindings(
    fields: &mut crate::sqlite::content::MessageFields<'_>,
    capture: &mut Capture,
) -> Result<(), StoreError> {
    use rustx_observation::content::{ContentRepresentation, ContentSource};
    for binding in &mut capture.content {
        let ContentSource::CanonicalMessageBlock {
            component,
            block_index,
            ..
        } = &binding.content_ref.source
        else {
            return Err(storage("expected canonical content"));
        };
        let mut value = None;
        if binding
            .path
            .last()
            .is_some_and(|field| field == "arguments")
        {
            value = fields.descriptor(
                *component,
                block_index.get(),
                ContentRepresentation::RawJsonUtf8,
            )?;
        }
        let reference = if let Some(raw) = value {
            raw
        } else {
            fields
                .descriptor(
                    *component,
                    block_index.get(),
                    binding.content_ref.representation,
                )?
                .ok_or_else(|| storage("canonical descriptor missing native byte index"))?
        };
        *binding = binding.resolve(&std::sync::Arc::new(reference));
    }
    Ok(())
}

//! Commit-time observation descriptor indexes.
//!
//! These writers run inside the caller's canonical, Journal, pending, or
//! publication transaction and derive finite display headers from the facts
//! that transaction commits. They are read layouts only, never authority.

#[cfg(any(test, feature = "test-hooks"))]
use super::PUBLICATION_CAPTURE_WORK;
#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static DESCRIPTOR_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0,0)) }; }
use super::{cut, has_text_preview, identity, kind, message_locator};
use crate::observation::capture::Capture;
use crate::observation::transcript::{RuntimeClientInboundReceipt, RuntimeClientTranscriptEntry};
use crate::observation::{HEADER_ENCODED_MAX, HEADER_PAGE_MAX, MessageHeader, TranscriptHeader};
use crate::sqlite::statements::FixedStatements;
use crate::sqlite::{Connection, ConversationStoreError, Transaction, params, storage};
use rustx_types::message::types::{InboundKind, MessageBlock};
use rustx_types::observation::bounded::bounded_bytes;
use rustx_types::runtime::identity::ConversationId;

pub fn append_message_metadata(
    connection: &Connection,
    conversation: &ConversationId,
    message: &MessageBlock,
    count: usize,
    position: Option<u64>,
    semantic_fits: bool,
    capture: &mut Capture,
) -> Result<bool, ConversationStoreError> {
    let mut metadata_deferred = false;
    if let Some(position) = position {
        let source = rustx_types::observation::content::ContentSource::CanonicalMessageBlock {
            component:
                rustx_types::observation::content::CanonicalContentComponent::MessageMetadata,
            locator: message_locator(message.id(), position),
            block_index: rustx_types::message::types::ContentBlockIndex::new(0),
        };
        if let Some(reference) = crate::sqlite::content::descriptor(
            connection,
            conversation,
            &source,
            rustx_types::observation::content::ContentRepresentation::CanonicalJsonV1,
        )? {
            metadata_deferred = !semantic_fits || reference.readable_end > 1024;
            capture.content.push(
                crate::observation::cut::ContentBinding {
                    source_path: None,
                    path: vec!["display".into()],
                    content_ref: reference.into(),
                    deferred: metadata_deferred,
                }
                .into(),
            );
        }
    }
    if let Some(position) = position {
        for index in 0..count.min(HEADER_PAGE_MAX) {
            let binary_source =
                rustx_types::observation::content::ContentSource::CanonicalMessageBlock {
                    component:
                        rustx_types::observation::content::CanonicalContentComponent::Payload,
                    locator: message_locator(message.id(), position),
                    block_index: rustx_types::message::types::ContentBlockIndex::new(
                        u32::try_from(index).map_err(|_| storage("block index"))?,
                    ),
                };
            if let Some(reference) = crate::sqlite::content::descriptor(
                connection,
                conversation,
                &binary_source,
                rustx_types::observation::content::ContentRepresentation::BinaryBytes,
            )? {
                let mut path = vec!["display".into()];
                if matches!(message, MessageBlock::Tool(_)) {
                    path.push("result".into());
                }
                path.extend(["content".into(), index.to_string(), "binary".into()]);
                capture.content.push(
                    crate::observation::cut::ContentBinding {
                        source_path: None,
                        path,
                        content_ref: reference.into(),
                        deferred: true,
                    }
                    .into(),
                );
            }
            let source = rustx_types::observation::content::ContentSource::CanonicalMessageBlock {
                component:
                    rustx_types::observation::content::CanonicalContentComponent::BlockMetadata,
                locator: message_locator(message.id(), position),
                block_index: rustx_types::message::types::ContentBlockIndex::new(
                    u32::try_from(index).map_err(|_| storage("canonical block index exhausted"))?,
                ),
            };
            if let Some(reference) = crate::sqlite::content::descriptor(
                connection,
                conversation,
                &source,
                rustx_types::observation::content::ContentRepresentation::CanonicalJsonV1,
            )? && reference.readable_end > 1024
            {
                metadata_deferred = true;
                let mut path = vec!["display".into()];
                if matches!(message, MessageBlock::Tool(_)) {
                    path.push("result".into());
                }
                path.extend(["content".into(), index.to_string()]);
                capture.content.push(
                    crate::observation::cut::ContentBinding {
                        source_path: None,
                        path,
                        content_ref: reference.into(),
                        deferred: true,
                    }
                    .into(),
                );
            }
        }
    }

    Ok(metadata_deferred)
}

#[must_use]
pub fn message_source_label(message: &MessageBlock) -> Option<String> {
    match message {
        MessageBlock::User(user) => Some(
            match user.source {
                rustx_types::message::types::UserSource::Human => "human",
                rustx_types::message::types::UserSource::Agent { .. } => "agent",
                rustx_types::message::types::UserSource::Session { .. } => "session",
                rustx_types::message::types::UserSource::Fleet => "fleet",
                rustx_types::message::types::UserSource::ExternalSystem => "external_system",
                rustx_types::message::types::UserSource::Runtime => "runtime",
                rustx_types::message::types::UserSource::Extension { .. } => "certified_extension",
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
                    rustx_types::message::types::AssistantContentBlock::ToolCall(_)
                )
            })
            .count() as u64,
        _ => 0,
    }
}

#[cfg(not(any(test, feature = "test-hooks")))]
pub type PublicationHeader = ();

#[cfg(any(test, feature = "test-hooks"))]
/// A single publication's finite pre-trim draft. It never outlives the
/// canonical transaction and is admitted only without custom SQL triggers.
/// Keep the pre-trim value: shorter final raw bindings can restore a display
/// that the original canonical representation could not fit.
#[derive(Debug)]
pub struct PublicationHeader {
    pub header: MessageHeader,
    pub captured_bindings: usize,
}

struct CapturedMessageHeader {
    header: MessageHeader,
    #[cfg(any(test, feature = "test-hooks"))]
    captured_bindings: usize,
    inline: bool,
    bytes: Option<Vec<u8>>,
}

#[derive(Clone, Copy)]
pub enum Adoption<'a> {
    Live(&'a crate::PendingInboundItem),
    Inherited(RuntimeClientInboundReceipt),
}

#[allow(clippy::too_many_lines)]
pub fn index_message_capture(
    connection: &Connection,
    message: &MessageBlock,
    position: Option<u64>,
    retain_publication: bool,
    transcript_cursor: Option<crate::TranscriptCursor>,
    adopting: Option<Adoption<'_>>,
    preserve_admission: bool,
) -> Result<Option<PublicationHeader>, ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    PUBLICATION_CAPTURE_WORK.with(|work| {
        let (messages, reused) = work.get();
        work.set((messages + 1, reused));
    });
    let conversation = identity(connection)?;
    let CapturedMessageHeader {
        mut header,
        #[cfg(any(test, feature = "test-hooks"))]
        captured_bindings,
        #[cfg(any(test, feature = "test-hooks"))]
        bytes,
        ..
    } = capture_message_header(
        connection,
        &conversation,
        message,
        position,
        transcript_cursor,
        adopting,
    )?;
    let (bytes, prepared) = match retain_publication {
        #[cfg(any(test, feature = "test-hooks"))]
        true => {
            if let Some(bytes) = bytes {
                ensure_message_header_renderable(&header)?;
                (
                    bytes,
                    Some(PublicationHeader {
                        header,
                        captured_bindings,
                    }),
                )
            } else {
                let prepared =
                    (rustx_types::observation::preflight::bounded_fit(&header, 128 * 1024)
                        == Some(true))
                    .then(|| PublicationHeader {
                        header: header.clone(),
                        captured_bindings,
                    });
                (message_header_bytes(&mut header)?, prepared)
            }
        }
        _ => {
            let original = if preserve_admission && header.transcript_cursor.is_some() {
                let cursor = header.transcript_cursor.take();
                let admitted = bounded_bytes(&header, HEADER_ENCODED_MAX).is_some();
                header.transcript_cursor = cursor;
                admitted
                    .then(|| serde_json::to_vec(&header).ok())
                    .flatten()
                    .filter(|bytes| bytes.len() <= HEADER_ENCODED_MAX)
            } else {
                None
            };
            let bytes = match original {
                Some(bytes) => {
                    ensure_message_header_renderable(&header)?;
                    bytes
                }
                None => message_header_bytes(&mut header)?,
            };
            (bytes, None)
        }
    };
    let result = if let MessageBlock::Tool(tool) = message {
        let result = crate::sqlite::observation_tools::result_header(&tool.result);
        Some(
            bounded_bytes(&result, HEADER_ENCODED_MAX)
                .ok_or_else(|| storage("native Tool result summary exceeds header budget"))?,
        )
    } else {
        None
    };
    connection.execute_cached(
        "UPDATE entries SET header_json=?2,tool_result_json=?3,header_journal=CASE WHEN header_json IS NULL THEN coalesce(wire_sequence,(SELECT (record->>'$.event_seq')+?4 FROM conversations WHERE rowid=rustx_conversation_row())) ELSE header_journal END WHERE conversation_id=rustx_conversation_row() AND message_id=?1",
        params![message.id().as_str(), bytes, result, matches!(adopting, Some(Adoption::Live(_)))],
    ).map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    Ok(prepared)
}

fn capture_message_header(
    connection: &Connection,
    conversation: &ConversationId,
    message: &MessageBlock,
    position: Option<u64>,
    transcript_cursor: Option<crate::TranscriptCursor>,
    adopting: Option<Adoption<'_>>,
) -> Result<CapturedMessageHeader, ConversationStoreError> {
    let captured = captured_message_header(
        connection,
        conversation,
        message,
        position,
        transcript_cursor,
        adopting,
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
            true,
        );
    }
    Ok(captured)
}

#[allow(clippy::too_many_lines)]
fn captured_message_header(
    connection: &Connection,
    conversation: &ConversationId,
    message: &MessageBlock,
    position: Option<u64>,
    transcript_cursor: Option<crate::TranscriptCursor>,
    adopting: Option<Adoption<'_>>,
    out_of_line: bool,
) -> Result<CapturedMessageHeader, ConversationStoreError> {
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
    if position.is_some() {
        canonical_bindings(connection, conversation, &mut capture)?;
    } else {
        capture.content.clear();
    }
    #[cfg(any(test, feature = "test-hooks"))]
    let captured_bindings = capture.content.len();
    let metadata_deferred = append_message_metadata(
        connection,
        conversation,
        message,
        count,
        position,
        semantic_fits,
        &mut capture,
    )?;
    let deferred = !semantic_fits
        || payload_deferred
        || metadata_deferred
        || message.id().as_str().len() > 256;
    let mut header = MessageHeader {
        input_id: match adopting {
            Some(Adoption::Live(item))
                if item.message.source == rustx_types::message::types::UserSource::Human =>
            {
                crate::observation::app_server_input_id(item.correlation.as_deref())
            }
            _ => None,
        },
        inbound: match adopting {
            Some(Adoption::Inherited(receipt)) => Some(receipt),
            Some(Adoption::Live(item)) => {
                item.delivery
                    .as_ref()
                    .map(|delivery| RuntimeClientInboundReceipt {
                        trigger: delivery.trigger,
                        followup: item.message.kind == InboundKind::QueuedMessage,
                    })
            }
            None => None,
        },
        deliveries: if let (Some(position), MessageBlock::Tool(tool)) = (position, message) {
            crate::sqlite::observation_delivery::committed(tool)
                .then(|| crate::sqlite::observation_delivery::head(connection, position, 0, 8))
                .transpose()?
        } else {
            None
        },
        tool_calls: Vec::new(),
        transcript_cursor,
        identity: (message.id().as_str().len() <= 256).then(|| message.id().clone()),
        locator: position.map(|position| {
            rustx_types::observation::content::CanonicalContentLocator::ByLedgerPosition {
                position,
            }
        }),
        ledger_position: position,
        role: role.into(),
        source_label: message_source_label(message),
        peer: match message {
            MessageBlock::User(rustx_types::message::types::UserMessageBlock {
                source: rustx_types::message::types::UserSource::Session { session_id, name },
                ..
            }) => Some(crate::observation::transcript::RuntimeClientPeer {
                session_id: session_id.clone(),
                name: name.clone(),
            }),
            _ => None,
        },
        agent_id: match message {
            MessageBlock::User(user) => match &user.source {
                rustx_types::message::types::UserSource::Agent { agent_id }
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
                    && matches!(user.source, rustx_types::message::types::UserSource::Human) =>
            {
                user.timestamp
            }
            _ => None,
        },
        opening_preview: match message {
            MessageBlock::User(user) if user.kind == InboundKind::Message => {
                crate::preview::preview_of(user)
            }
            _ => None,
        },
        has_text_preview: has_text_preview(message),
        opening_prompt: matches!(message,MessageBlock::User(value) if value.kind==InboundKind::Message && matches!(value.source,rustx_types::message::types::UserSource::Human|rustx_types::message::types::UserSource::Agent {..}) && value.content.iter().any(|block|matches!(block,rustx_types::message::types::UserContentBlock::Text(text) if text.text.split_whitespace().next().is_some()))),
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
        #[cfg(any(test, feature = "test-hooks"))]
        captured_bindings,
        inline,
        bytes,
    })
}

pub(super) fn pending_message_header(
    connection: &Connection,
    conversation: &ConversationId,
    message: rustx_types::message::types::UserMessageBlock,
) -> Result<MessageHeader, ConversationStoreError> {
    let mut source = MessageBlock::User(message);
    let CapturedMessageHeader {
        mut header, bytes, ..
    } = capture_message_header(connection, conversation, &source, None, None, None)?;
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

pub fn index_message(
    connection: &Connection,
    message: &MessageBlock,
    position: Option<u64>,
) -> Result<(), ConversationStoreError> {
    let cursor = crate::sqlite::canonical::ledger::load_transcript_reference(
        connection,
        "message",
        message.id().as_str(),
    )?;
    index_message_capture(connection, message, position, false, cursor, None, false).map(|_| ())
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

fn ensure_message_header_renderable(header: &MessageHeader) -> Result<(), ConversationStoreError> {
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

pub fn message_header_bytes(header: &mut MessageHeader) -> Result<Vec<u8>, ConversationStoreError> {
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
                    rustx_types::observation::content::ContentSource::CanonicalMessageBlock {
                        component:
                            rustx_types::observation::content::CanonicalContentComponent::MessageMetadata,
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
            use rustx_types::observation::content::{CanonicalContentComponent, ContentSource};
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
    entry: &RuntimeClientTranscriptEntry,
) -> Result<TranscriptHeader, ConversationStoreError> {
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

fn transcript_header_bytes(
    mut header: TranscriptHeader,
) -> Result<Vec<u8>, ConversationStoreError> {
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
) -> Result<(), ConversationStoreError> {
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
    history: &crate::sqlite::history_cache::Owner,
    kind: &str,
    event: &rustx_types::events::types::RuntimeEventEnvelope,
    cursor: crate::TranscriptCursor,
    members: Option<&crate::observation::AttemptMemberCounts>,
    execution: Option<&crate::sqlite::observation_execution::Captured>,
) -> Result<Vec<u8>, ConversationStoreError> {
    let header = if kind == "attempt_terminal" {
        let mut cut = super::read_cut(transaction, &event.conversation_id, Some(history))?;
        cut.read.transcript = cursor.get();
        let counts = members.ok_or_else(|| storage("native member header unavailable"))?;
        let process = crate::sqlite::observation_members::pending_process_view(
            &cut,
            counts.clone(),
            cursor,
            event.sequence,
            execution,
        )?
        .ok_or_else(|| storage("native terminal process unavailable"))?;
        terminal_header(kind, event, cursor, process)
    } else {
        other_native_header(transaction, kind, event, cursor)?
    };
    transcript_header_bytes(header)
}

fn terminal_header(
    kind: &str,
    event: &rustx_types::events::types::RuntimeEventEnvelope,
    cursor: crate::TranscriptCursor,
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
        display: Some(
            crate::observation::transcript::RuntimeClientTranscriptEntry {
                input_id: None,
                inbound: None,
                cursor: crate::observation::transcript::RuntimeClientTranscriptCursor::new(
                    cursor.get(),
                ),
                item:
                    crate::observation::transcript::RuntimeClientTranscriptItem::AttemptTerminal {
                        turn: process,
                    },
                tool_calls: Vec::new(),
                turn_process: None,
                completed_response: None,
                response_pending: false,
            },
        ),
        content: Vec::new(),
        collections: Vec::new(),
        deferred: false,
    }
}

pub fn index_native_event(
    transaction: &Transaction<'_>,
    kind: &str,
    event: &rustx_types::events::types::RuntimeEventEnvelope,
    cursor: crate::TranscriptCursor,
) -> Result<(), ConversationStoreError> {
    let header = if kind == "attempt_terminal" {
        let cut = cut(transaction, &event.conversation_id)?;
        let process = crate::sqlite::observation_members::process_view(
            transaction,
            &cut,
            crate::sqlite::observation_members::at_sequence(transaction, event.sequence)?,
            Some(cursor),
        )?
        .ok_or_else(|| storage("native terminal process unavailable"))?;
        terminal_header(kind, event, cursor, process)
    } else {
        other_native_header(transaction, kind, event, cursor)?
    };
    store_transcript_header(transaction, kind, header)
}

fn other_native_header(
    connection: &Connection,
    kind: &str,
    event: &rustx_types::events::types::RuntimeEventEnvelope,
    cursor: crate::TranscriptCursor,
) -> Result<TranscriptHeader, ConversationStoreError> {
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
        rustx_types::events::types::RuntimeEvent::InteractionRequested { .. } => {
            crate::TranscriptItem::InteractionRequested { event: event_copy }
        }
        rustx_types::events::types::RuntimeEvent::InteractionSettled { .. } => {
            crate::TranscriptItem::InteractionSettled { event: event_copy }
        }
        rustx_types::events::types::RuntimeEvent::WorkflowDeliveryCommitted { .. } => {
            crate::TranscriptItem::WorkflowDelivery { event: event_copy }
        }
        rustx_types::events::types::RuntimeEvent::ConfigurationApplied { .. } => {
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
    cursor: crate::TranscriptCursor,
) -> Result<TranscriptHeader, ConversationStoreError> {
    let page = crate::TranscriptPage {
        inherited_through: crate::TranscriptCursor::new(0),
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
    cursor: crate::TranscriptCursor,
) -> Result<(), ConversationStoreError> {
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
        return store_transcript_header(transaction,kind,TranscriptHeader {
            tool_calls:Vec::new(),cursor,reference_kind:kind.into(),reference_id:id.into(),message:None,
            display:Some(crate::observation::transcript::RuntimeClientTranscriptEntry { input_id:None, inbound:None, cursor:crate::observation::transcript::RuntimeClientTranscriptCursor::new(cursor.get()), item:crate::observation::transcript::RuntimeClientTranscriptItem::AttemptTerminal{turn:process}, tool_calls:Vec::new(),turn_process:None,completed_response:None,response_pending:false }),
            content:Vec::new(),collections:Vec::new(),deferred:false,
        });
    }
    let header = item_header(transaction, kind, id, item, cursor)?;
    store_transcript_header(transaction, kind, header)
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn take_publication_capture_work() -> (usize, usize) {
    PUBLICATION_CAPTURE_WORK.with(|work| work.replace((0, 0)))
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn record_descriptor_work(hit: bool) {
    DESCRIPTOR_WORK.with(|work| {
        let (decodes, hits) = work.get();
        work.set((decodes + usize::from(!hit), hits + usize::from(hit)));
    });
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn descriptor_work() -> (usize, usize) {
    DESCRIPTOR_WORK.with(|work| work.replace((0, 0)))
}

pub fn canonical_bindings(
    connection: &Connection,
    conversation: &ConversationId,
    capture: &mut Capture,
) -> Result<(), ConversationStoreError> {
    for binding in &mut capture.content {
        let raw = if binding
            .path
            .last()
            .is_some_and(|field| field == "arguments")
        {
            crate::sqlite::content::descriptor(
                connection,
                conversation,
                &binding.content_ref.source,
                rustx_types::observation::content::ContentRepresentation::RawJsonUtf8,
            )?
        } else {
            None
        };
        if let Some(reference) = raw.or(crate::sqlite::content::descriptor(
            connection,
            conversation,
            &binding.content_ref.source,
            binding.content_ref.representation,
        )?) {
            *binding = binding.resolve(&std::sync::Arc::new(reference));
        } else {
            return Err(storage("canonical descriptor missing native byte index"));
        }
    }
    Ok(())
}

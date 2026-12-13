//! Serve original-content ranges from their owning durable values.
use super::content_metadata::{AssistantMetadata, MessageMetadata};
use super::{
    Connection, ConversationId, ConversationStoreError, MessageBlock, OptionalExtension,
    PublicationFrame, PublicationPayload, PublicationStreamId, params, storage,
};
use crate::sqlite::statements::FixedStatements;
use base64::Engine;
use rustx_types::message::types::{AssistantContentBlock, ContentBlockIndex, UserContentBlock};
use rustx_types::observation::content::{
    CONTENT_READ_MAX_BYTES, CONTENT_SAFE_INTEGER_MAX, CanonicalContentComponent,
    CanonicalContentLocator, ContentChunk, ContentRef, ContentRepresentation as Rep,
    ContentSource as Source,
};
use rustx_types::runtime::identity::ArtifactId;
use rustx_types::tools::types::ToolResultContent;
use std::collections::BTreeMap;
use std::io::Read as _;

#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static SOURCE_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) }; }
#[cfg(any(test, feature = "test-hooks"))]
pub fn record_canonical_lookup() {
    SOURCE_WORK.with(|work| {
        let (lookups, encodes) = work.get();
        work.set((lookups + 1, encodes));
    });
}
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_source_work() -> (usize, usize) {
    SOURCE_WORK.with(|work| work.replace((0, 0)))
}
#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static LAST_READ_WORK: std::cell::Cell<(usize,usize)> = const { std::cell::Cell::new((0,0)) }; }
#[cfg(any(test, feature = "test-hooks"))]
pub fn last_read_work() -> (usize, usize) {
    LAST_READ_WORK.with(std::cell::Cell::get)
}

fn invalid() -> ConversationStoreError {
    ConversationStoreError::InvalidReference("content source or read evidence unavailable".into())
}

pub fn validate_canonical_locator(
    locator: &CanonicalContentLocator,
) -> Result<(), ConversationStoreError> {
    match locator {
        CanonicalContentLocator::ByMessageId { message_id } if message_id.as_str().len() <= 256 => {
            Ok(())
        }
        CanonicalContentLocator::ByLedgerPosition { position }
            if *position > 0 && *position <= CONTENT_SAFE_INTEGER_MAX =>
        {
            Ok(())
        }
        _ => Err(invalid()),
    }
}

pub fn canonical_position(
    connection: &Connection,
    locator: &CanonicalContentLocator,
) -> Result<u64, ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    record_canonical_lookup();
    let position = match locator {
        CanonicalContentLocator::ByMessageId { message_id } => connection
            .query_row_cached(
                "SELECT message_ordinal FROM ledger_entries WHERE message_id=?1",
                [message_id.as_str()],
                |row| row.get::<_, u64>(0),
            )
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
            .ok_or_else(invalid)?,
        CanonicalContentLocator::ByLedgerPosition { position } => {
            if *position == 0 || *position > CONTENT_SAFE_INTEGER_MAX {
                return Err(invalid());
            }
            let exists: bool = connection
                .query_row_cached(
                    "SELECT EXISTS(SELECT 1 FROM ledger_entries WHERE message_ordinal=?1)",
                    [*position],
                    |row| row.get(0),
                )
                .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
            if !exists {
                return Err(invalid());
            }
            *position
        }
    };
    Ok(position)
}
fn descriptor_source<'a>(
    connection: &Connection,
    source: &'a Source,
) -> Result<(std::borrow::Cow<'a, Source>, Option<u64>), ConversationStoreError> {
    if let Source::CanonicalMessageBlock {
        component,
        locator: locator @ CanonicalContentLocator::ByMessageId { message_id },
        block_index,
    } = source
        && message_id.as_str().len() > 256
    {
        let position = canonical_position(connection, locator)?;
        let source = Source::CanonicalMessageBlock {
            component: *component,
            locator: CanonicalContentLocator::ByLedgerPosition { position },
            block_index: *block_index,
        };
        validate_resolved_canonical(&source, position)?;
        return Ok((std::borrow::Cow::Owned(source), Some(position)));
    }
    let position = validate_source(connection, source)?;
    Ok((std::borrow::Cow::Borrowed(source), position))
}

fn validate_canonical_shape(
    locator: &CanonicalContentLocator,
    block_index: rustx_types::message::types::ContentBlockIndex,
    component: CanonicalContentComponent,
) -> Result<(), ConversationStoreError> {
    validate_canonical_locator(locator)?;
    if matches!(
        component,
        CanonicalContentComponent::MessageMetadata | CanonicalContentComponent::TodoEffects
    ) && block_index.get() != 0
    {
        return Err(invalid());
    }
    Ok(())
}

fn validate_resolved_canonical(
    source: &Source,
    position: u64,
) -> Result<(), ConversationStoreError> {
    let Source::CanonicalMessageBlock {
        locator,
        block_index,
        component,
    } = source
    else {
        return Err(invalid());
    };
    validate_canonical_shape(locator, *block_index, *component)?;
    if matches!(locator, CanonicalContentLocator::ByLedgerPosition { position: actual } if *actual != position)
    {
        return Err(invalid());
    }
    Ok(())
}

fn validate_source(
    connection: &Connection,
    source: &Source,
) -> Result<Option<u64>, ConversationStoreError> {
    match source {
        Source::CanonicalMessageBlock {
            locator,
            block_index,
            component,
        } => {
            validate_canonical_shape(locator, *block_index, *component)?;
            return canonical_position(connection, locator).map(Some);
        }
        Source::LivePublicationPrefix {
            stream_id,
            message_id,
            attempt_id,
            turn_id,
            publication_request_id,
            ..
        } => {
            if [
                stream_id.as_str(),
                message_id.as_str(),
                attempt_id.as_str(),
                turn_id.as_str(),
                publication_request_id.as_str(),
            ]
            .iter()
            .any(|id| id.len() > 256)
            {
                return Err(invalid());
            }
            // Prove the full frozen owner tuple in SQL. A range read must not
            // materialize an arbitrarily large stored identity or source body.
            let record =
                super::publication::document::read(connection, stream_id)?.ok_or_else(invalid)?;
            if &record.start.message_id != message_id
                || &record.start.attempt_id != attempt_id
                || &record.start.turn_id != turn_id
                || &record.start.request_id != publication_request_id
            {
                return Err(invalid());
            }
            if record.settlement.is_some() {
                return Err(invalid());
            }
        }
        // Retained only by the change fact's own transition; the frontier
        // check of every read proves it exists.
        Source::ConfigurationInstructions { journal_sequence }
        | Source::ConfigurationCatalog { journal_sequence } => {
            if *journal_sequence > CONTENT_SAFE_INTEGER_MAX {
                return Err(invalid());
            }
        }
    }
    Ok(None)
}
pub fn descriptor(
    connection: &Connection,
    conversation: &ConversationId,
    source: &Source,
    representation: Rep,
) -> Result<Option<ContentRef>, ConversationStoreError> {
    let (source, position) = descriptor_source(connection, source)?;
    descriptor_resolved(connection, conversation, &source, representation, position)
}

/// The caller just read this source's ledger position in the same transaction.
/// It must not retain this fact across a write (including a trigger or rollback).
pub fn canonical_descriptor_at_position(
    connection: &Connection,
    conversation: &ConversationId,
    source: &Source,
    representation: Rep,
    position: u64,
) -> Result<Option<ContentRef>, ConversationStoreError> {
    validate_resolved_canonical(source, position)?;
    descriptor_resolved(
        connection,
        conversation,
        source,
        representation,
        Some(position),
    )
}

fn descriptor_resolved(
    connection: &Connection,
    conversation: &ConversationId,
    source: &Source,
    representation: Rep,
    position: Option<u64>,
) -> Result<Option<ContentRef>, ConversationStoreError> {
    Ok(
        representation_value(connection, conversation, source, representation, position)?.map(
            |value| ContentRef {
                conversation_id: conversation.clone(),
                source: source.clone(),
                representation,
                content_revision: 1,
                readable_end: value.len(),
            },
        ),
    )
}

pub fn descriptor_at(
    connection: &Connection,
    conversation: &ConversationId,
    source: &Source,
    representation: Rep,
    revision: u64,
) -> Result<Option<ContentRef>, ConversationStoreError> {
    if revision != 1 {
        return Ok(None);
    }
    descriptor(connection, conversation, source, representation)
}

pub fn read(
    connection: &Connection,
    conversation: &ConversationId,
    reference: &ContentRef,
    offset: u64,
    max_bytes: u32,
) -> Result<ContentChunk, ConversationStoreError> {
    let (bytes, end) = read_bytes(connection, conversation, reference, offset, max_bytes)?;
    #[cfg(any(test, feature = "test-hooks"))]
    SOURCE_WORK.with(|work| {
        let (lookups, encodes) = work.get();
        work.set((lookups, encodes + 1));
    });
    Ok(ContentChunk {
        content_ref: reference.clone(),
        offset,
        data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        end_offset: end,
        readable_end: reference.readable_end,
        next_offset: (end < reference.readable_end).then_some(end),
        complete: end == reference.readable_end,
    })
}

/// Same validation and bytes as the public content chunk, without its transport
/// Base64 allocation or `ContentRef` clone. No evidence survives this call.
pub fn read_bytes(
    connection: &Connection,
    conversation: &ConversationId,
    reference: &ContentRef,
    offset: u64,
    max_bytes: u32,
) -> Result<(Vec<u8>, u64), ConversationStoreError> {
    read_bytes_at_position(connection, conversation, reference, offset, max_bytes, None)
}

/// Like `canonical_descriptor_at_position`, this is only for a continuous read
/// phase whose caller already resolved the same source in the current snapshot.
pub fn canonical_read_bytes_at_position(
    connection: &Connection,
    conversation: &ConversationId,
    reference: &ContentRef,
    offset: u64,
    max_bytes: u32,
    position: u64,
) -> Result<(Vec<u8>, u64), ConversationStoreError> {
    read_bytes_at_position(
        connection,
        conversation,
        reference,
        offset,
        max_bytes,
        Some(position),
    )
}

fn read_bytes_at_position(
    connection: &Connection,
    conversation: &ConversationId,
    reference: &ContentRef,
    offset: u64,
    max_bytes: u32,
    known_position: Option<u64>,
) -> Result<(Vec<u8>, u64), ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    LAST_READ_WORK.with(|work| work.set((0, 0)));
    if reference.conversation_id != *conversation || reference.content_revision != 1 {
        return Err(invalid());
    }
    if max_bytes == 0 || max_bytes > CONTENT_READ_MAX_BYTES {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let position = if let Some(position) = known_position {
        validate_resolved_canonical(&reference.source, position)?;
        Some(position)
    } else {
        validate_source(connection, &reference.source)?
    };
    let value = representation_value(
        connection,
        conversation,
        &reference.source,
        reference.representation,
        position,
    )?
    .ok_or_else(invalid)?;
    if value.len() != reference.readable_end || value.len() > CONTENT_SAFE_INTEGER_MAX {
        return Err(invalid());
    }
    if offset > value.len() {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let end = (offset + u64::from(max_bytes)).min(value.len());
    #[cfg(any(test, feature = "test-hooks"))]
    LAST_READ_WORK.with(|work| work.set((1, usize::try_from(value.len()).unwrap_or(usize::MAX))));
    Ok((value.range(offset, end)?, end))
}

pub(crate) fn canonical_json(
    value: &(impl serde::Serialize + ?Sized),
) -> Result<Vec<u8>, ConversationStoreError> {
    let mut value = serde_json::to_value(value).map_err(|error| storage(error.to_string()))?;
    value.sort_all_objects();
    serde_json::to_vec(&value).map_err(|error| storage(error.to_string()))
}

pub(crate) fn structural_json(
    value: &(impl serde::Serialize + schemars::JsonSchema),
) -> Result<Vec<u8>, ConversationStoreError> {
    let mut bytes = Vec::new();
    rustx_types::observation::structural_json::to_writer(&mut bytes, value)
        .map_err(|error| storage(error.to_string()))?;
    Ok(bytes)
}

pub(crate) fn value_chunk(
    bytes: &[u8],
    offset: u64,
    max_bytes: u32,
) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
    let readable_end = bytes.len() as u64;
    if offset > readable_end || max_bytes == 0 || max_bytes > CONTENT_READ_MAX_BYTES {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let end_offset = (offset + u64::from(max_bytes)).min(readable_end);
    Ok(crate::observation::ObservationValueChunk {
        bytes: byte_range(bytes, offset, end_offset)?.to_vec(),
        end_offset,
        readable_end,
        next_offset: (end_offset < readable_end).then_some(end_offset),
    })
}

fn range_index(index: u64) -> Result<usize, ConversationStoreError> {
    usize::try_from(index).map_err(|_| ConversationStoreError::InvalidContentRange)
}

fn byte_range(bytes: &[u8], start: u64, end: u64) -> Result<&[u8], ConversationStoreError> {
    bytes
        .get(range_index(start)?..range_index(end)?)
        .ok_or(ConversationStoreError::InvalidContentRange)
}

enum Value {
    Bytes(Vec<u8>),
    TodoEffects {
        result: std::sync::Arc<rustx_types::tools::types::ToolExecutionResult>,
        len: u64,
    },
    Artifact(crate::artifacts::ArtifactReadHandle),
}

impl Value {
    fn len(&self) -> u64 {
        match self {
            Self::Bytes(bytes) => bytes.len() as u64,
            Self::TodoEffects { len, .. } => *len,
            Self::Artifact(reader) => reader.len,
        }
    }

    fn range(self, offset: u64, end: u64) -> Result<Vec<u8>, ConversationStoreError> {
        match self {
            Self::Bytes(bytes) => Ok(byte_range(&bytes, offset, end)?.to_vec()),
            Self::TodoEffects { result, .. } => {
                let bytes = canonical_json(&result.todo_effects)?;
                Ok(byte_range(&bytes, offset, end)?.to_vec())
            }
            Self::Artifact(mut reader) => {
                let mut result = Vec::with_capacity(range_index(end - offset)?);
                let mut buffer = vec![0; 65_536];
                let mut verification = reader.verification();
                let mut start = 0;
                while start < reader.len {
                    let count = range_index((reader.len - start).min(buffer.len() as u64))?;
                    let chunk = &mut buffer[..count];
                    reader.read_exact(chunk).map_err(|_| invalid())?;
                    reader
                        .verify_chunk(&mut verification, start, chunk)
                        .map_err(|_| invalid())?;
                    let next = start + count as u64;
                    if offset < next && end > start {
                        result.extend_from_slice(byte_range(
                            chunk,
                            offset.saturating_sub(start),
                            end.min(next) - start,
                        )?);
                    }
                    start = next;
                }
                reader
                    .finish_verification(verification)
                    .map_err(|_| invalid())?;
                Ok(result)
            }
        }
    }
}

pub(crate) fn message_at(
    connection: &Connection,
    position: u64,
) -> Result<MessageBlock, ConversationStoreError> {
    let json: String = connection
        .query_row_cached(
            "SELECT resolved_message_json FROM canonical_messages WHERE message_ordinal=?1",
            [position],
            |row| row.get(0),
        )
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    super::decode(&json, "canonical message")
}

// Sorting object keys changes no byte lengths in this typed array. Count
// without allocating a JSON tree when only a descriptor is being captured.
fn todo_effects_len(
    result: &rustx_types::tools::types::ToolExecutionResult,
) -> Result<u64, ConversationStoreError> {
    crate::observation::bounded::encoded_len_admitted(&result.todo_effects, usize::MAX)
        .map(|len| len as u64)
        .ok_or_else(|| storage("cannot measure canonical Todo effects"))
}

fn message_metadata(
    conversation: &ConversationId,
    message: &MessageBlock,
    locator: &CanonicalContentLocator,
) -> Result<Vec<u8>, ConversationStoreError> {
    let reference = match message {
        MessageBlock::Tool(tool)
            if !crate::observation::tool::inline_todo_effects(&tool.result) =>
        {
            Some(ContentRef {
                conversation_id: conversation.clone(),
                source: Source::todo_effects(locator.clone()),
                representation: Rep::CanonicalJsonV1,
                content_revision: 1,
                readable_end: todo_effects_len(&tool.result)?,
            })
        }
        _ => None,
    };
    canonical_json(&MessageMetadata(message, reference))
}

fn todo_effects_value(message: MessageBlock) -> Result<Option<Value>, ConversationStoreError> {
    let MessageBlock::Tool(tool) = message else {
        return Ok(None);
    };
    if tool.result.todo_effects.is_empty() {
        return Ok(None);
    }
    Ok(Some(Value::TodoEffects {
        len: todo_effects_len(&tool.result)?,
        result: tool.result,
    }))
}

fn representation_value(
    connection: &Connection,
    conversation: &ConversationId,
    source: &Source,
    rep: Rep,
    position: Option<u64>,
) -> Result<Option<Value>, ConversationStoreError> {
    use CanonicalContentComponent::{
        BlockMetadata, MessageMetadata as Metadata, Payload, TodoEffects,
    };
    let bytes = match source {
        Source::CanonicalMessageBlock {
            block_index,
            component,
            ..
        } => {
            let position = position.expect("resolved canonical source");
            let index = block_index.get() as usize;
            if (*component, rep) == (Payload, Rep::RawJsonUtf8) {
                return Ok(raw_at(connection, position)?
                    .remove(&block_index.get())
                    .map(|raw| Value::Bytes(raw.into_bytes())));
            }
            let message = message_at(connection, position)?;
            match (component, rep) {
                (Metadata, Rep::CanonicalJsonV1) => message_metadata(
                    conversation,
                    &message,
                    &super::observation::message_locator(message.id(), position),
                )?,
                (TodoEffects, Rep::CanonicalJsonV1) => return todo_effects_value(message),
                (BlockMetadata, Rep::CanonicalJsonV1) => match &message {
                    MessageBlock::Assistant(message) => {
                        let Some(block) = message.content.get(index) else {
                            return Ok(None);
                        };
                        canonical_json(&AssistantMetadata(block))?
                    }
                    MessageBlock::User(message) => {
                        let Some(block) = message.content.get(index) else {
                            return Ok(None);
                        };
                        let kind = match block {
                            UserContentBlock::Text(_) => "text",
                            UserContentBlock::Image(_) => "image",
                            UserContentBlock::File(_) => "file",
                            UserContentBlock::UploadedFile(_) => "uploaded_file",
                        };
                        canonical_json(&serde_json::json!({"type":kind}))?
                    }
                    MessageBlock::Tool(message) => {
                        let Some(block) = message.result.content.get(index) else {
                            return Ok(None);
                        };
                        let kind = match block {
                            ToolResultContent::Text(_) => "text",
                            ToolResultContent::Json { .. } => "json",
                            ToolResultContent::Image(_) => "image",
                            ToolResultContent::File(_) => "file",
                        };
                        canonical_json(&serde_json::json!({"type":kind}))?
                    }
                },
                (Payload, Rep::BinaryBytes) => {
                    let Some(id) = artifact_id(&message, index) else {
                        return Ok(None);
                    };
                    return Ok(artifact_root(connection)
                        .and_then(|root| {
                            crate::artifacts::ArtifactStore::open_archive_reader(&root, id).ok()
                        })
                        .map(Value::Artifact));
                }
                (Payload, _) => {
                    return payload(&message, index, rep).map(|bytes| bytes.map(Value::Bytes));
                }
                _ => return Ok(None),
            }
        }
        Source::LivePublicationPrefix { .. } => return Ok(None),
        Source::ConfigurationInstructions { journal_sequence }
        | Source::ConfigurationCatalog { journal_sequence } => {
            if rep != Rep::Utf8Text {
                return Ok(None);
            }
            let field = if matches!(source, Source::ConfigurationInstructions { .. }) {
                "$.instructions"
            } else {
                "$.catalog"
            };
            let text: Option<String> = connection.query_row_cached(
                "SELECT json_extract(content,?2) FROM addressed_revisions WHERE scope=rustx_conversation_row() AND kind='configuration_change' AND key=?1 AND seq=1",
                params![journal_sequence.to_string(), field], |row| row.get(0),
            ).optional().map_err(|error| super::sqlite_error(&error, error.to_string()))?;
            let Some(text) = text else { return Ok(None) };
            text.into_bytes()
        }
    };
    Ok(Some(Value::Bytes(bytes)))
}

fn artifact_root(connection: &Connection) -> Option<std::path::PathBuf> {
    use std::path::Path;

    let database = Path::new(connection.path()?);
    let root = database
        .parent()
        .filter(|path| !path.as_os_str().is_empty())?;
    if database.file_name()? != "store.sqlite" || root.parent()?.file_name()? != "sessions" {
        return Some(root.to_owned());
    }
    let artifacts = crate::artifacts::ArtifactStore::session_root(database);
    (artifacts.canonicalize().ok()? == root.canonicalize().ok()?.join("artifacts"))
        .then_some(artifacts)
}

fn payload(
    message: &MessageBlock,
    index: usize,
    rep: Rep,
) -> Result<Option<Vec<u8>>, ConversationStoreError> {
    let bytes = match message {
        MessageBlock::User(message) => match (message.content.get(index), rep) {
            (Some(UserContentBlock::Text(text)), Rep::Utf8Text) => text.text.as_bytes().to_vec(),
            (
                Some(
                    block @ (UserContentBlock::Image(_)
                    | UserContentBlock::File(_)
                    | UserContentBlock::UploadedFile(_)),
                ),
                Rep::CanonicalJsonV1,
            ) => canonical_json(block)?,
            _ => return Ok(None),
        },
        MessageBlock::Assistant(message) => match (message.content.get(index), rep) {
            (Some(AssistantContentBlock::Text(text)), Rep::Utf8Text) => {
                text.text.as_bytes().to_vec()
            }
            (Some(AssistantContentBlock::Reasoning(reasoning)), Rep::Utf8Text) => reasoning
                .text
                .as_deref()
                .unwrap_or_default()
                .as_bytes()
                .to_vec(),
            (Some(AssistantContentBlock::Refusal(refusal)), Rep::Utf8Text) => {
                refusal.text.as_bytes().to_vec()
            }
            (Some(AssistantContentBlock::ToolCall(call)), Rep::CanonicalJsonV1) => {
                canonical_json(&call.arguments)?
            }
            (Some(block @ AssistantContentBlock::Image(_)), Rep::CanonicalJsonV1) => {
                canonical_json(block)?
            }
            _ => return Ok(None),
        },
        MessageBlock::Tool(message) => match (message.result.content.get(index), rep) {
            (Some(ToolResultContent::Text(text)), Rep::Utf8Text) => text.text.as_bytes().to_vec(),
            (Some(ToolResultContent::Json { value }), Rep::CanonicalJsonV1) => {
                canonical_json(value)?
            }
            (
                Some(block @ (ToolResultContent::Image(_) | ToolResultContent::File(_))),
                Rep::CanonicalJsonV1,
            ) => canonical_json(block)?,
            _ => return Ok(None),
        },
    };
    Ok(Some(bytes))
}

fn artifact_id(message: &MessageBlock, index: usize) -> Option<&ArtifactId> {
    match message {
        MessageBlock::User(message) => match message.content.get(index)? {
            UserContentBlock::Image(image) => Some(&image.artifact_id),
            UserContentBlock::File(file) => Some(&file.artifact_id),
            _ => None,
        },
        MessageBlock::Assistant(message) => match message.content.get(index)? {
            AssistantContentBlock::Image(image) => Some(&image.artifact_id),
            _ => None,
        },
        MessageBlock::Tool(message) => match message.result.content.get(index)? {
            ToolResultContent::Image(image) => Some(&image.artifact_id),
            ToolResultContent::File(file) => Some(&file.artifact_id),
            _ => None,
        },
    }
}

fn raw_at(
    connection: &Connection,
    position: u64,
) -> Result<BTreeMap<u32, String>, ConversationStoreError> {
    let json: String = connection
        .query_row_cached(
            "SELECT raw_tool_arguments FROM ledger_entries WHERE message_ordinal=?1",
            [position],
            |row| row.get(0),
        )
        .map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    super::decode(&json, "canonical raw arguments")
}

pub fn publication_arguments(
    connection: &Connection,
    stream: &PublicationStreamId,
    final_frames: &[PublicationFrame],
) -> Result<BTreeMap<u32, String>, ConversationStoreError> {
    let staged = super::publication::document::frames(connection, stream)?;
    let mut arguments = BTreeMap::<u32, String>::new();
    for frame in staged.iter().chain(final_frames) {
        if let PublicationPayload::ProposedToolCallArgumentsSuffix {
            block_index,
            suffix,
            ..
        } = &frame.payload
            && !suffix.is_empty()
        {
            arguments
                .entry(block_index.get())
                .or_default()
                .push_str(suffix);
        }
    }
    Ok(arguments)
}

pub fn pending_message_metadata(
    conversation: &ConversationId,
    source: Source,
    message: &MessageBlock,
) -> Result<ContentRef, ConversationStoreError> {
    let Source::CanonicalMessageBlock { locator, .. } = &source else {
        return Err(invalid());
    };
    let readable_end = message_metadata(conversation, message, locator)?.len() as u64;
    Ok(ContentRef {
        conversation_id: conversation.clone(),
        source,
        representation: Rep::CanonicalJsonV1,
        content_revision: 1,
        readable_end,
    })
}

pub fn canonical_raw_arguments(
    connection: &Connection,
    messages: &[MessageBlock],
) -> Result<Vec<crate::CanonicalRawToolArguments>, ConversationStoreError> {
    let mut items = Vec::new();
    for message in messages {
        let MessageBlock::Assistant(assistant) = message else {
            continue;
        };
        let position = canonical_position(
            connection,
            &CanonicalContentLocator::ByMessageId {
                message_id: assistant.id.clone(),
            },
        )?;
        for (block, text) in raw_at(connection, position)? {
            items.push(crate::CanonicalRawToolArguments {
                message_id: assistant.id.clone(),
                block_index: ContentBlockIndex::new(block),
                bytes: text.into_bytes(),
            });
        }
    }
    Ok(items)
}

pub fn store_raw_arguments(
    connection: &Connection,
    item: &crate::CanonicalRawToolArguments,
) -> Result<(), ConversationStoreError> {
    let raw = std::str::from_utf8(&item.bytes).map_err(|_| invalid())?;
    connection.execute_cached(
        "UPDATE entries SET record=json_set(record,'$.raw_tool_arguments',json_set(raw_tool_arguments,?2,?3)) WHERE conversation_id=rustx_conversation_row() AND message_id=?1",
        params![item.message_id.as_str(), format!("$.\"{}\"", item.block_index.get()), raw],
    ).map_err(|error| super::sqlite_error(&error, error.to_string()))?;
    Ok(())
}

pub fn validate_source_cut(
    connection: &Connection,
    conversation: &ConversationId,
    reference: &ContentRef,
    cut: &crate::observation::ObservationReadCut,
) -> Result<(), ConversationStoreError> {
    if reference.conversation_id != *conversation
        || cut.read.conversation_id != *conversation
        || cut.ledger_through != cut.read.ledger_through
    {
        return Err(invalid());
    }
    super::observation::validate(connection, conversation, cut)?;
    validate_source(connection, &reference.source)?;
    let allowed = match &reference.source {
        Source::CanonicalMessageBlock { locator, .. } => {
            let position = canonical_position(connection, locator)?;
            position<=cut.ledger_through && connection.query_row("SELECT (header_journal<=?2 OR conversation_id<>rustx_conversation_row()) AND (transcript_kind IS NULL OR position<=?3) FROM ledger_entries WHERE message_ordinal=?1 AND header_json IS NOT NULL",params![position,cut.read.journal,cut.read.transcript],|row|row.get::<_,bool>(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?.unwrap_or(false)
        }
        Source::LivePublicationPrefix { .. } => true,
        Source::ConfigurationInstructions { journal_sequence }
        | Source::ConfigurationCatalog { journal_sequence } => {
            *journal_sequence <= cut.read.journal
        }
    };
    if !allowed {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
#[path = "content_binary_tests.rs"]
mod binary_tests;

#[cfg(test)]
#[path = "content_source_read_tests.rs"]
mod source_read_tests;

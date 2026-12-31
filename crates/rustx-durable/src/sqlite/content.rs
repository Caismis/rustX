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
pub(super) mod pages;

#[cfg(not(any(test, feature = "test-hooks")))]
fn record_read(_: usize) {}

#[cfg(any(test, feature = "test-hooks"))]
fn record_read(count: usize) {
    LAST_READ_WORK.with(|work| {
        let (pages, bytes) = work.get();
        work.set((pages + 1, bytes + count));
    });
}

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
        CanonicalContentLocator::ByWorkflowDelivery { .. } => return Err(invalid()),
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
    let source = source.as_ref();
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
    cut: Option<&crate::observation::ObservationReadCut>,
) -> Result<ContentChunk, ConversationStoreError> {
    let source = cut.map_or(ReadSource::Current, ReadSource::Published);
    let (bytes, end) = read_bytes_from(
        connection,
        conversation,
        reference,
        offset,
        max_bytes,
        source,
    )?;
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

/// The caller resolved the source in this transaction, with no intervening writes.
pub fn canonical_read_bytes_at_position(
    connection: &Connection,
    conversation: &ConversationId,
    reference: &ContentRef,
    offset: u64,
    max_bytes: u32,
    position: u64,
) -> Result<(Vec<u8>, u64), ConversationStoreError> {
    read_bytes_from(
        connection,
        conversation,
        reference,
        offset,
        max_bytes,
        ReadSource::Canonical(position),
    )
}

#[derive(Clone, Copy)]
enum ReadSource<'a> {
    Current,
    Canonical(u64),
    Published(&'a crate::observation::ObservationReadCut),
}

fn read_bytes_from(
    connection: &Connection,
    conversation: &ConversationId,
    reference: &ContentRef,
    offset: u64,
    max_bytes: u32,
    source: ReadSource<'_>,
) -> Result<(Vec<u8>, u64), ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    LAST_READ_WORK.with(|work| work.set((0, 0)));
    if reference.conversation_id != *conversation || reference.content_revision != 1 {
        return Err(invalid());
    }
    if max_bytes == 0 || max_bytes > CONTENT_READ_MAX_BYTES {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let position = match source {
        ReadSource::Canonical(position) => {
            validate_resolved_canonical(&reference.source, position)?;
            Some(position)
        }
        ReadSource::Current => validate_source(connection, &reference.source)?,
        ReadSource::Published(cut) => {
            let position = validate_source(connection, &reference.source)?;
            validate_prefix(connection, &reference.source, position, cut)?;
            position
        }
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
    Ok((value.range(connection, offset, end)?, end))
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
    Pages {
        id: i64,
        len: u64,
    },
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
            Self::Pages { len, .. } | Self::TodoEffects { len, .. } => *len,
            Self::Artifact(reader) => reader.len,
        }
    }

    fn range(
        self,
        connection: &Connection,
        offset: u64,
        end: u64,
    ) -> Result<Vec<u8>, ConversationStoreError> {
        match self {
            Self::Pages { id, len } => pages::read(connection, id, len, offset, end),
            Self::Bytes(bytes) => Ok(byte_range(&bytes, offset, end)?.to_vec()),
            Self::TodoEffects { result, .. } => {
                let bytes = canonical_json(&result.todo_effects)?;
                Ok(byte_range(&bytes, offset, end)?.to_vec())
            }
            Self::Artifact(reader) => reader
                .read_range(offset, range_index(end - offset)?.max(1))
                .map_err(|_| invalid()),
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
    record_read(json.len());
    super::decode(&json, "canonical message")
}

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

fn todo_effects_value(message: &MessageBlock) -> Result<Option<Value>, ConversationStoreError> {
    let MessageBlock::Tool(tool) = message else {
        return Ok(None);
    };
    if tool.result.todo_effects.is_empty() {
        return Ok(None);
    }
    Ok(Some(Value::TodoEffects {
        len: todo_effects_len(&tool.result)?,
        result: std::sync::Arc::clone(&tool.result),
    }))
}

fn block_metadata(
    message: &MessageBlock,
    index: usize,
) -> Result<Option<Vec<u8>>, ConversationStoreError> {
    if let MessageBlock::Assistant(message) = message {
        return message
            .content
            .get(index)
            .map(|block| canonical_json(&AssistantMetadata(block)))
            .transpose();
    }
    super::observation::canonical_blocks::shape(message, index)
        .map(|(kind, _, _)| canonical_json(&serde_json::json!({"type":kind})))
        .transpose()
}

pub(super) struct MessageFields<'a> {
    connection: &'a Connection,
    conversation: &'a ConversationId,
    locator: &'a CanonicalContentLocator,
    position: u64,
    inline: Option<MessageBlock>,
}

impl<'a> MessageFields<'a> {
    pub(super) fn from_resolved_position(
        connection: &'a Connection,
        conversation: &'a ConversationId,
        locator: &'a CanonicalContentLocator,
        position: u64,
    ) -> Self {
        Self {
            connection,
            conversation,
            locator,
            position,
            inline: None,
        }
    }

    pub(super) fn descriptor(
        &mut self,
        component: CanonicalContentComponent,
        block: u32,
        representation: Rep,
    ) -> Result<Option<ContentRef>, ConversationStoreError> {
        let source = Source::CanonicalMessageBlock {
            locator: self.locator.clone(),
            component,
            block_index: ContentBlockIndex::new(block),
        };
        validate_resolved_canonical(&source, self.position)?;
        Ok(self
            .value(component, block, representation)?
            .map(|value| ContentRef {
                conversation_id: self.conversation.clone(),
                source,
                representation,
                content_revision: 1,
                readable_end: value.len(),
            }))
    }

    fn value(
        &mut self,
        component: CanonicalContentComponent,
        block_index: u32,
        rep: Rep,
    ) -> Result<Option<Value>, ConversationStoreError> {
        use CanonicalContentComponent::{
            BlockMetadata, MessageMetadata as Metadata, Payload, TodoEffects,
        };
        let connection = self.connection;
        let conversation = self.conversation;
        let position = self.position;
        if (component, rep) == (Payload, Rep::RawJsonUtf8) {
            let inline: Option<String> = connection.query_row_cached(
                    "SELECT CASE WHEN octet_length(record)<=?2 THEN raw_tool_arguments END FROM ledger_entries WHERE message_ordinal=?1",
                    params![position,CONTENT_READ_MAX_BYTES], |row| row.get(0),
                ).map_err(|error| super::sqlite_error(&error,error.to_string()))?;
            if let Some(json) = inline {
                record_read(json.len());
                let mut raw: BTreeMap<u32, String> =
                    super::decode(&json, "canonical raw arguments")?;
                return Ok(raw
                    .remove(&block_index)
                    .map(|text| Value::Bytes(text.into_bytes())));
            }
            return pages::lookup(connection, &pages::raw_key(position, block_index));
        }
        if self.inline.is_none() {
            if let pages::CanonicalField::Indexed(value) =
                pages::canonical(connection, position, block_index, component, rep)?
            {
                return Ok(value);
            }
            self.inline = Some(message_at(connection, position)?);
        }
        let index = block_index as usize;
        let message = self.inline.as_ref().expect("inline canonical message");
        match (component, rep) {
            (Metadata, Rep::CanonicalJsonV1) => message_metadata(
                conversation,
                message,
                &super::observation::message_locator(message.id(), position),
            )
            .map(|bytes| Some(Value::Bytes(bytes))),
            (TodoEffects, Rep::CanonicalJsonV1) => todo_effects_value(message),
            (BlockMetadata, Rep::CanonicalJsonV1) => {
                Ok(block_metadata(message, index)?.map(Value::Bytes))
            }
            (Payload, Rep::BinaryBytes) => {
                let Some(id) = artifact_id(message, index) else {
                    return Ok(None);
                };
                Ok(artifact(connection, id))
            }
            (Payload, _) => payload(message, index, rep).map(|bytes| bytes.map(Value::Bytes)),
            _ => Ok(None),
        }
    }
}

fn representation_value(
    connection: &Connection,
    conversation: &ConversationId,
    source: &Source,
    rep: Rep,
    position: Option<u64>,
) -> Result<Option<Value>, ConversationStoreError> {
    match source {
        Source::CanonicalMessageBlock {
            block_index,
            component,
            locator,
        } => {
            let position = position.expect("resolved canonical source");
            MessageFields::from_resolved_position(connection, conversation, locator, position)
                .value(*component, block_index.get(), rep)
        }
        Source::LivePublicationPrefix { .. } => Ok(None),
        Source::ConfigurationInstructions { journal_sequence }
        | Source::ConfigurationCatalog { journal_sequence } => {
            if rep != Rep::Utf8Text {
                return Ok(None);
            }
            let field = if matches!(source, Source::ConfigurationInstructions { .. }) {
                "instructions"
            } else {
                "catalog"
            };
            pages::lookup(connection, &format!("config/{journal_sequence}/{field}"))
        }
    }
}

fn artifact(connection: &Connection, id: &ArtifactId) -> Option<Value> {
    crate::artifacts::ArtifactStore::open_archive_reader(&artifact_root(connection)?, id)
        .ok()
        .map(Value::Artifact)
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
            (
                Some(UserContentBlock::Text(text) | UserContentBlock::RuntimeArchive(text)),
                Rep::Utf8Text,
            ) => text.text.as_bytes().to_vec(),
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
    record_read(json.len());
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
    let position = canonical_position(
        connection,
        &CanonicalContentLocator::ByMessageId {
            message_id: item.message_id.clone(),
        },
    )?;
    pages::store(
        connection,
        &pages::raw_key(position, item.block_index.get()),
        &item.bytes,
    )
}

fn validate_prefix(
    connection: &Connection,
    source: &Source,
    position: Option<u64>,
    cut: &crate::observation::ObservationReadCut,
) -> Result<(), ConversationStoreError> {
    let allowed = match source {
        Source::CanonicalMessageBlock { .. } => {
            let position = position.ok_or_else(invalid)?;
            position <= cut.ledger_through
                && connection
                    .query_row(
                        "SELECT (header_journal<=?2 OR conversation_id<>rustx_conversation_row())
                   AND (transcript_kind IS NULL OR position<=?3)
                 FROM ledger_entries WHERE message_ordinal=?1 AND header_json IS NOT NULL",
                        params![position, cut.read.journal, cut.read.transcript],
                        |row| row.get::<_, bool>(0),
                    )
                    .optional()
                    .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
                    .unwrap_or(false)
        }
        Source::LivePublicationPrefix { .. } => false,
        Source::ConfigurationInstructions { journal_sequence }
        | Source::ConfigurationCatalog { journal_sequence } => {
            *journal_sequence <= cut.read.journal
        }
    };
    allowed.then_some(()).ok_or_else(invalid)
}

#[cfg(test)]
#[path = "content_binary_tests.rs"]
mod binary_tests;

#[cfg(test)]
#[path = "content_source_read_tests.rs"]
mod source_read_tests;

//! Transaction-owned byte indexes. A 64 KiB range touches at most nine 8 KiB
//! stream rows or two 64 KiB immutable rows. Binary artifacts authenticate
//! at most two complete 64 KiB file chunks.
use super::content_metadata::{AssistantMetadata, AuditMetadata, MessageMetadata};
use super::{
    AssistantContentBlock, Connection, ConversationId, ConversationStoreError, MessageBlock,
    OptionalExtension, PublicationAudit, PublicationFrame, PublicationPayload, PublicationStreamId,
    Serialize, params, storage,
};
use crate::sqlite::statements::FixedStatements;
use base64::Engine;
use rustx_types::observation::content::{
    CONTENT_READ_MAX_BYTES, CONTENT_SAFE_INTEGER_MAX, CanonicalContentComponent,
    CanonicalContentLocator, ContentChunk, ContentRef, ContentRepresentation as Rep,
    ContentSource as Source,
};
#[path = "content_keys.rs"]
pub mod keys;
const SEGMENT: u64 = 65_536;
const SEGMENT_BYTES: usize = 65_536;
const STREAM_SEGMENT_BYTES: usize = 8_192;

// Copy-through settlement preserves segment ordinals for audit text and raw
// Tool arguments. Keep their geometry aligned with the live suffixes.
fn segment_bytes(kind: &str, representation: Rep) -> usize {
    match (kind, representation) {
        ("live" | "audit", Rep::Utf8Text | Rep::RawJsonUtf8) | ("canonical", Rep::RawJsonUtf8) => {
            STREAM_SEGMENT_BYTES
        }
        _ => SEGMENT_BYTES,
    }
}

pub fn register_tail_function(connection: &Connection) -> Result<(), ConversationStoreError> {
    use rusqlite::functions::FunctionFlags;
    connection
        .create_scalar_function(
            "rustx_append_content",
            2,
            FunctionFlags::SQLITE_UTF8
                | FunctionFlags::SQLITE_DETERMINISTIC
                | FunctionFlags::SQLITE_INNOCUOUS,
            |context| {
                let prefix = context
                    .get_raw(0)
                    .as_blob()
                    .map_err(|error| rusqlite::Error::UserFunctionError(error.into()))?;
                let suffix = context
                    .get_raw(1)
                    .as_blob()
                    .map_err(|error| rusqlite::Error::UserFunctionError(error.into()))?;
                let length = prefix
                    .len()
                    .checked_add(suffix.len())
                    .filter(|length| *length <= SEGMENT_BYTES)
                    .ok_or_else(|| {
                        rusqlite::Error::UserFunctionError(
                            std::io::Error::other("content segment exceeds 64 KiB").into(),
                        )
                    })?;
                #[cfg(any(test, feature = "test-hooks"))]
                inline_tests::record_tail_copy(length);
                let mut bytes = Vec::with_capacity(length);
                bytes.extend_from_slice(prefix);
                bytes.extend_from_slice(suffix);
                Ok(bytes)
            },
        )
        .map_err(|error| storage(error.to_string()))
}
#[path = "content_binary.rs"]
mod binary;
pub use binary::create_schema as create_binary_schema;
#[cfg(any(test, feature = "test-hooks"))]
#[path = "content_binary_tests.rs"]
mod binary_tests;
#[cfg(any(test, feature = "test-hooks"))]
#[path = "content_inline_tests.rs"]
mod inline_tests;
#[cfg(test)]
#[path = "content_source_read_tests.rs"]
mod source_read_tests;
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
                "SELECT position FROM message_ledger WHERE message_id=?1",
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
                    "SELECT EXISTS(SELECT 1 FROM message_ledger WHERE position=?1)",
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
fn canonical_key(connection: &Connection, id: &str) -> Result<String, ConversationStoreError> {
    let position: u64 = connection
        .query_row_cached(
            "SELECT position FROM message_ledger WHERE message_id=?1",
            [id],
            |row| row.get(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    Ok(format!("ledger:{position}"))
}
fn storage_key(
    source: &Source,
    position: Option<u64>,
) -> (&'static str, std::borrow::Cow<'_, str>, u32) {
    if let Source::CanonicalMessageBlock {
        component,
        block_index,
        ..
    } = source
    {
        return (
            component.key(),
            std::borrow::Cow::Owned(format!(
                "ledger:{}",
                position.expect("canonical source was resolved before deriving its storage key")
            )),
            block_index.get(),
        );
    }
    source.key()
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
    if component == CanonicalContentComponent::MessageMetadata && block_index.get() != 0 {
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
        }
        | Source::DurableTranscriptAudit {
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
            let settlement = record.settlement;
            if matches!(source, Source::DurableTranscriptAudit { .. }) {
                let retained: bool = connection
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM publication_audits WHERE stream_id=?1)",
                        [stream_id.as_str()],
                        |row| row.get(0),
                    )
                    .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
                if !retained {
                    return Err(invalid());
                }
            }
            match source {
                Source::LivePublicationPrefix { .. } if settlement.is_some() => {
                    return Err(invalid());
                }
                Source::DurableTranscriptAudit { .. }
                    if !matches!(
                        settlement,
                        Some(
                            rustx_publication::PublicationSettlement::Incomplete
                                | rustx_publication::PublicationSettlement::Unaccepted
                        )
                    ) =>
                {
                    return Err(invalid());
                }
                _ => {}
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
/// Frontiers and original-raw evidence are still independently read below.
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
    let (kind, id, block) = storage_key(source, position);
    let evidence:Option<(u64,u64)>=connection.query_row_cached("SELECT revision,readable_end FROM content_frontiers WHERE source_kind=?1 AND source_id=?2 AND block_index=?3 AND representation=?4 ORDER BY revision DESC LIMIT 1",params![kind, keys::read(connection, kind, &id)?,block,representation.key()],|row|Ok((row.get(0)?,row.get(1)?))).optional().map_err(|e|storage(e.to_string()))?;
    if evidence.is_none() && representation == Rep::RawJsonUtf8 {
        let retained: bool = connection
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM content_segments WHERE source_kind=?1 AND source_id=?2 AND block_index=?3 AND representation=?4)")
            .map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?
            .query_row(params![kind, keys::read(connection, kind, &id)?, block, representation.key()], |row| row.get(0))
            .map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
        if retained {
            return Err(storage(
                "retained original raw arguments frontier unavailable",
            ));
        }
    }
    Ok(evidence.map(|(content_revision, readable_end)| ContentRef {
        conversation_id: conversation.clone(),
        source: source.clone(),
        representation,
        content_revision,
        readable_end,
    }))
}
pub fn descriptor_at(
    connection: &Connection,
    conversation: &ConversationId,
    source: &Source,
    representation: Rep,
    revision: u64,
) -> Result<Option<ContentRef>, ConversationStoreError> {
    let (source, position) = descriptor_source(connection, source)?;
    if revision > CONTENT_SAFE_INTEGER_MAX {
        return Err(invalid());
    }
    let (kind, id, block) = storage_key(&source, position);
    let evidence:Option<u64>=connection.query_row("SELECT readable_end FROM content_frontiers WHERE source_kind=?1 AND source_id=?2 AND block_index=?3 AND representation=?4 AND revision=?5",params![kind, keys::read(connection, kind, &id)?,block,representation.key(),revision],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    Ok(evidence.map(|readable_end| ContentRef {
        conversation_id: conversation.clone(),
        source: source.into_owned(),
        representation,
        content_revision: revision,
        readable_end,
    }))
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
    if reference.conversation_id != *conversation
        || reference.readable_end > CONTENT_SAFE_INTEGER_MAX
        || reference.content_revision > CONTENT_SAFE_INTEGER_MAX
    {
        return Err(invalid());
    }
    if offset > CONTENT_SAFE_INTEGER_MAX || max_bytes == 0 || max_bytes > CONTENT_READ_MAX_BYTES {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let position = if let Some(position) = known_position {
        validate_resolved_canonical(&reference.source, position)?;
        Some(position)
    } else {
        validate_source(connection, &reference.source)?
    };
    let (kind, id, block) = storage_key(&reference.source, position);
    let frontier:Option<u64>=connection.query_row_cached("SELECT readable_end FROM content_frontiers WHERE source_kind=?1 AND source_id=?2 AND block_index=?3 AND representation=?4 AND revision=?5",params![kind, keys::read(connection, kind, &id)?,block,reference.representation.key(),reference.content_revision],|row|row.get(0)).optional().map_err(|e|storage(e.to_string()))?;
    if frontier != Some(reference.readable_end) {
        return Err(invalid());
    }
    if offset > reference.readable_end {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let end = offset
        .checked_add(u64::from(max_bytes))
        .ok_or_else(invalid)?
        .min(reference.readable_end);
    let bytes = if reference.representation == Rep::BinaryBytes {
        if kind != "canonical" {
            return Err(invalid());
        }
        binary::range(
            connection,
            id.as_ref(),
            block,
            offset,
            end,
            reference.readable_end,
        )?
    } else {
        range_bytes_at(
            connection,
            (kind, id.as_ref(), block, reference.representation),
            reference.content_revision,
            offset,
            end,
        )?
    };
    Ok((bytes, end))
}
pub fn range_bytes(
    connection: &Connection,
    key: (&str, &str, u32, Rep),
    offset: u64,
    end: u64,
) -> Result<Vec<u8>, ConversationStoreError> {
    range_bytes_at(connection, key, 1, offset, end)
}
fn range_bytes_at(
    connection: &Connection,
    key: (&str, &str, u32, Rep),
    revision: u64,
    offset: u64,
    end: u64,
) -> Result<Vec<u8>, ConversationStoreError> {
    range_bytes_segmented(
        connection,
        key,
        revision,
        offset,
        end,
        segment_bytes(key.0, key.3) as u64,
    )
}

fn range_bytes_segmented(
    connection: &Connection,
    key: (&str, &str, u32, Rep),
    revision: u64,
    offset: u64,
    end: u64,
    segment_size: u64,
) -> Result<Vec<u8>, ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    LAST_READ_WORK.with(|work| work.set((0, 0)));
    if offset > end || end - offset > u64::from(CONTENT_READ_MAX_BYTES) {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let (kind, id, block, representation) = key;
    let source_id = keys::read(connection, kind, id)?;
    let mut bytes = Vec::with_capacity(usize::try_from(end - offset).map_err(|_| invalid())?);
    let mut offset = offset;
    if super::content_encoding::inline_first(kind, representation)
        && offset < segment_size
        && offset < end
    {
        let first_end = end.min(segment_size);
        range_bytes_query(
            connection,
            "SELECT 0,substr(bytes,?5+1,?6-?5) FROM content_frontiers WHERE source_kind=?1 AND source_id=?2 AND block_index=?3 AND representation=?4 AND revision=?7",
            &[
                &kind,
                &source_id,
                &block,
                &representation.key(),
                &offset,
                &first_end,
                &revision,
            ],
            offset,
            first_end,
            segment_size,
            &mut bytes,
        )?;
        offset = first_end;
    }
    range_bytes_query(
        connection,
        "SELECT segment,substr(bytes,MAX(0,?7-segment*?9)+1,MIN(?9,?8-segment*?9)-MAX(0,?7-segment*?9)) FROM content_segments WHERE source_kind=?1 AND source_id=?2 AND block_index=?3 AND representation=?4 AND segment>=?5 AND segment<=?6 ORDER BY segment LIMIT (?6-?5+1)",
        &[
            &kind,
            &source_id,
            &block,
            &representation.key(),
            &(offset / segment_size),
            &((end.saturating_sub(1)) / segment_size),
            &offset,
            &end,
            &segment_size,
        ],
        offset,
        end,
        segment_size,
        &mut bytes,
    )?;
    Ok(bytes)
}
fn range_bytes_query(
    connection: &Connection,
    sql: &str,
    bindings: &[&dyn rusqlite::ToSql],
    offset: u64,
    end: u64,
    segment_size: u64,
    bytes: &mut Vec<u8>,
) -> Result<(), ConversationStoreError> {
    let before = bytes.len();
    if end > offset {
        // Both physical stores append selected slices into one bounded output.
        // Borrow the current SQLite cell instead of allocating a temporary Vec.
        let mut stmt = connection
            .prepare_cached(sql)
            .map_err(|e| storage(e.to_string()))?;
        let mut rows = stmt.query(bindings).map_err(|e| storage(e.to_string()))?;
        let mut expected_segment = offset / segment_size;
        while let Some(row) = rows.next().map_err(|e| storage(e.to_string()))? {
            let segment: u64 = row.get(0).map_err(|e| storage(e.to_string()))?;
            let data = row
                .get_ref(1)
                .map_err(|e| storage(e.to_string()))?
                .as_blob()
                .map_err(|e| storage(e.to_string()))?;
            #[cfg(any(test, feature = "test-hooks"))]
            LAST_READ_WORK.with(|work| {
                let (rows, bytes) = work.get();
                work.set((rows + 1, bytes + data.len()));
            });
            if segment != expected_segment {
                return Err(invalid());
            }
            expected_segment += 1;
            let start = segment.checked_mul(segment_size).ok_or_else(invalid)?;
            let expected =
                end.min(start.checked_add(segment_size).ok_or_else(invalid)?) - offset.max(start);
            if data.len() as u64 != expected {
                return Err(invalid());
            }
            bytes.extend_from_slice(data);
        }
        if (bytes.len() - before) as u64 != end - offset {
            return Err(invalid());
        }
    }
    Ok(())
}
fn put(
    connection: &Connection,
    key: (&str, &str, u32, Rep),
    revision: u64,
    bytes: &[u8],
    append: bool,
) -> Result<(), ConversationStoreError> {
    put_segmented(
        connection,
        key,
        revision,
        bytes,
        append,
        segment_bytes(key.0, key.3),
    )
}

fn put_segmented(
    connection: &Connection,
    key: (&str, &str, u32, Rep),
    revision: u64,
    bytes: &[u8],
    append: bool,
    segment_size: usize,
) -> Result<(), ConversationStoreError> {
    let (kind, id, block, representation) = key;
    keys::write(connection, kind, id)?;
    if revision > CONTENT_SAFE_INTEGER_MAX {
        return Err(invalid());
    }
    if !append && super::content_encoding::inline_first(kind, representation) {
        let end = u64::try_from(bytes.len())
            .ok()
            .filter(|end| *end <= CONTENT_SAFE_INTEGER_MAX)
            .ok_or_else(invalid)?;
        // These bytes already exist in the native value. Bind borrowed slices
        // directly, keeping overflow inserts before the authoritative frontier.
        if bytes.len() > segment_size {
            append_segments(
                connection,
                key,
                segment_size as u64,
                &bytes[segment_size..],
                segment_size,
            )?;
        }
        connection
            .execute_cached(
                "INSERT INTO content_frontiers(source_kind,source_id,block_index,representation,revision,readable_end,bytes) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![kind, keys::read(connection, kind, id)?, block, representation.key(), revision, end, &bytes[..bytes.len().min(segment_size)]],
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
        return Ok(());
    }
    let prior = if append {
        append_prior(connection, key, revision, segment_size as u64)?
    } else {
        0
    };
    let end = append_segments(connection, key, prior, bytes, segment_size)?;
    connection
        .execute_cached(
            "INSERT INTO content_frontiers(source_kind,source_id,block_index,representation,revision,readable_end) VALUES(?1,?2,?3,?4,?5,?6)",
            params![kind, keys::read(connection, kind, id)?, block, representation.key(), revision, end],
        )
        .map_err(|e| storage(e.to_string()))?;
    Ok(())
}

// The two ordered lookups each stop at the last row of their compound key.
const APPEND_PRIOR_SQL: &str = "
    SELECT frontier.revision, frontier.readable_end, tail.segment, tail.byte_count
    FROM (SELECT 1)
    LEFT JOIN (
        SELECT revision, readable_end FROM content_frontiers
        WHERE source_kind=?1 AND source_id=?2 AND block_index=?3 AND representation=?4
        ORDER BY revision DESC LIMIT 1
    ) AS frontier ON TRUE
    LEFT JOIN (
        SELECT segment, CASE WHEN typeof(bytes)='blob' THEN length(bytes) END AS byte_count
        FROM content_segments
        WHERE source_kind=?1 AND source_id=?2 AND block_index=?3 AND representation=?4
        ORDER BY segment DESC LIMIT 1
    ) AS tail ON TRUE";

fn append_prior(
    connection: &Connection,
    (kind, id, block, representation): (&str, &str, u32, Rep),
    revision: u64,
    segment_size: u64,
) -> Result<u64, ConversationStoreError> {
    let (previous, end, segment, length) = connection
        .query_row_cached(
            APPEND_PRIOR_SQL,
            params![
                kind,
                keys::read(connection, kind, id)?,
                block,
                representation.key()
            ],
            |row| {
                Ok((
                    row.get::<_, Option<u64>>(0)?,
                    row.get::<_, Option<u64>>(1)?,
                    row.get::<_, Option<u64>>(2)?,
                    row.get::<_, Option<u64>>(3)?,
                ))
            },
        )
        .map_err(|error| storage(error.to_string()))?;
    let prior = match (previous, end) {
        (None, None) => 0,
        (Some(previous), Some(end)) if previous < revision => end,
        _ => return Err(invalid()),
    };
    // A missing, regressed or inflated frontier must never start a second
    // prefix or authorize a hole, including at a segment boundary or on an
    // empty suffix. Check current storage within the append transaction.
    let actual = match (segment, length) {
        (None, None) => 0,
        (Some(segment), Some(length)) if (1..=segment_size).contains(&length) => segment
            .checked_mul(segment_size)
            .and_then(|offset| offset.checked_add(length))
            .ok_or_else(invalid)?,
        _ => return Err(invalid()),
    };
    if prior != actual {
        return Err(invalid());
    }
    Ok(prior)
}

/// Write one contiguous suffix without allocating a second whole payload.
fn append_segments(
    connection: &Connection,
    (kind, id, block, representation): (&str, &str, u32, Rep),
    prior: u64,
    bytes: &[u8],
    segment_size: usize,
) -> Result<u64, ConversationStoreError> {
    keys::write(connection, kind, id)?;
    let end = prior
        .checked_add(bytes.len() as u64)
        .filter(|v| *v <= CONTENT_SAFE_INTEGER_MAX)
        .ok_or_else(invalid)?;
    let mut consumed = 0usize;
    let width = segment_size as u64;
    if !prior.is_multiple_of(width) && !bytes.is_empty() {
        let segment = prior / width;
        let tail_length = prior % width;
        consumed = bytes
            .len()
            .min(segment_size - usize::try_from(tail_length).map_err(|_| invalid())?);
        // One lookup/update: borrow the SQLite cells inside the bounded BLOB
        // function, without returning a separate old-tail Vec to the caller.
        // SQL text concatenation cannot preserve all database encodings.
        // The selected frontier must match the actual tail.
        let changed = connection.execute_cached(
            "UPDATE content_segments SET bytes=rustx_append_content(bytes,?6) WHERE source_kind=?1 AND source_id=?2 AND block_index=?3 AND representation=?4 AND segment=?5 AND typeof(bytes)='blob' AND length(bytes)=?7",
            params![kind, keys::read(connection, kind, id)?,block,representation.key(),segment,&bytes[..consumed],tail_length],
        ).map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
        if changed != 1 {
            return Err(invalid());
        }
    }
    while consumed < bytes.len() {
        let start = consumed;
        consumed = consumed.saturating_add(segment_size).min(bytes.len());
        #[cfg(any(test, feature = "test-hooks"))]
        inline_tests::record_segment_insert();
        connection
            .execute_cached(
                "INSERT INTO content_segments VALUES(?1,?2,?3,?4,?5,?6)",
                params![
                    kind,
                    keys::read(connection, kind, id)?,
                    block,
                    representation.key(),
                    (prior + start as u64) / width,
                    &bytes[start..consumed]
                ],
            )
            .map_err(|e| storage(e.to_string()))?;
    }
    Ok(end)
}

/// Canonical raw JSON has one immutable revision after this transaction. Several
/// original suffixes may assemble that revision before it becomes visible.
fn append_canonical_raw(
    connection: &Connection,
    id: &str,
    block: u32,
    bytes: &[u8],
) -> Result<(), ConversationStoreError> {
    let prior: u64 = connection.query_row_cached(
        "SELECT COALESCE((SELECT readable_end FROM content_frontiers WHERE source_kind='canonical' AND source_id=?1 AND block_index=?2 AND representation='r' AND revision=1),0)",
        params![keys::read(connection,"canonical",id)?, block], |row| row.get(0),
    ).map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    let end = append_segments(
        connection,
        ("canonical", id, block, Rep::RawJsonUtf8),
        prior,
        bytes,
        STREAM_SEGMENT_BYTES,
    )?;
    connection.execute_cached(
        "INSERT INTO content_frontiers(source_kind,source_id,block_index,representation,revision,readable_end) VALUES('canonical',?1,?2,'r',1,?3) ON CONFLICT(source_kind,source_id,block_index,representation,revision) DO UPDATE SET readable_end=excluded.readable_end",
        params![keys::read(connection,"canonical",id)?, block, end],
    ).map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
    Ok(())
}

fn index_metadata(
    connection: &Connection,
    id: &str,
    index: usize,
    metadata: &impl Serialize,
) -> Result<(), ConversationStoreError> {
    super::content_encoding::put_json(
        connection,
        (
            "cb",
            id,
            u32::try_from(index).map_err(|_| invalid())?,
            Rep::CanonicalJsonV1,
        ),
        1,
        metadata,
    )
    .map(|_| ())
}
fn index_user_blocks(
    connection: &Connection,
    user: &rustx_types::message::types::UserMessageBlock,
) -> Result<(), ConversationStoreError> {
    let key = canonical_key(connection, user.id.as_str())?;
    let id = key.as_str();

    for (index, block) in user.content.iter().enumerate() {
        let kind = match block {
            rustx_types::message::types::UserContentBlock::Text(_) => "text",
            rustx_types::message::types::UserContentBlock::Image(_) => "image",
            rustx_types::message::types::UserContentBlock::File(_) => "file",
            rustx_types::message::types::UserContentBlock::UploadedFile(_) => "uploaded_file",
        };
        index_metadata(connection, id, index, &serde_json::json!({"type":kind}))?;
        match block {
            rustx_types::message::types::UserContentBlock::Image(image) => binary::index(
                connection,
                id,
                u32::try_from(index).map_err(|_| invalid())?,
                &image.artifact_id,
            )?,
            rustx_types::message::types::UserContentBlock::File(file) => binary::index(
                connection,
                id,
                u32::try_from(index).map_err(|_| invalid())?,
                &file.artifact_id,
            )?,
            _ => {}
        }
        let index = u32::try_from(index).map_err(|_| invalid())?;
        match block {
            rustx_types::message::types::UserContentBlock::Text(text) => put(
                connection,
                ("canonical", id, index, Rep::Utf8Text),
                1,
                text.text.as_bytes(),
                false,
            )?,
            other => {
                super::content_encoding::put_json(
                    connection,
                    ("canonical", id, index, Rep::CanonicalJsonV1),
                    1,
                    other,
                )?;
            }
        }
    }

    Ok(())
}
fn index_assistant_blocks(
    connection: &Connection,
    assistant: &rustx_types::message::types::AssistantMessageBlock,
) -> Result<(), ConversationStoreError> {
    let key = canonical_key(connection, assistant.id.as_str())?;
    let id = key.as_str();

    for (index, block) in assistant.content.iter().enumerate() {
        index_metadata(connection, id, index, &AssistantMetadata(block))?;
        if let AssistantContentBlock::Image(image) = block {
            binary::index(
                connection,
                id,
                u32::try_from(index).map_err(|_| invalid())?,
                &image.artifact_id,
            )?;
        }
        let index = u32::try_from(index).map_err(|_| invalid())?;
        match block {
            AssistantContentBlock::Text(text) => put(
                connection,
                ("canonical", id, index, Rep::Utf8Text),
                1,
                text.text.as_bytes(),
                false,
            )?,
            AssistantContentBlock::Reasoning(reasoning) => put(
                connection,
                ("canonical", id, index, Rep::Utf8Text),
                1,
                reasoning.text.as_deref().unwrap_or_default().as_bytes(),
                false,
            )?,
            AssistantContentBlock::Refusal(refusal) => put(
                connection,
                ("canonical", id, index, Rep::Utf8Text),
                1,
                refusal.text.as_bytes(),
                false,
            )?,
            AssistantContentBlock::ToolCall(call) => {
                super::content_encoding::put_json(
                    connection,
                    ("canonical", id, index, Rep::CanonicalJsonV1),
                    1,
                    &call.arguments,
                )?;
            }
            AssistantContentBlock::Image(_) => {
                super::content_encoding::put_json(
                    connection,
                    ("canonical", id, index, Rep::CanonicalJsonV1),
                    1,
                    block,
                )?;
            }
        }
    }

    Ok(())
}
fn index_tool_blocks(
    connection: &Connection,
    tool: &rustx_types::message::types::ToolMessageBlock,
) -> Result<(), ConversationStoreError> {
    let key = canonical_key(connection, tool.id.as_str())?;
    let id = key.as_str();

    for (index, block) in tool.result.content.iter().enumerate() {
        let kind = match block {
            rustx_types::tools::types::ToolResultContent::Text(_) => "text",
            rustx_types::tools::types::ToolResultContent::Json { .. } => "json",
            rustx_types::tools::types::ToolResultContent::Image(_) => "image",
            rustx_types::tools::types::ToolResultContent::File(_) => "file",
        };
        index_metadata(connection, id, index, &serde_json::json!({"type":kind}))?;
        match block {
            rustx_types::tools::types::ToolResultContent::Image(image) => binary::index(
                connection,
                id,
                u32::try_from(index).map_err(|_| invalid())?,
                &image.artifact_id,
            )?,
            rustx_types::tools::types::ToolResultContent::File(file) => binary::index(
                connection,
                id,
                u32::try_from(index).map_err(|_| invalid())?,
                &file.artifact_id,
            )?,
            _ => {}
        }
        let index = u32::try_from(index).map_err(|_| invalid())?;
        match block {
            rustx_types::tools::types::ToolResultContent::Text(text) => put(
                connection,
                ("canonical", id, index, Rep::Utf8Text),
                1,
                text.text.as_bytes(),
                false,
            )?,
            rustx_types::tools::types::ToolResultContent::Json { value } => {
                super::content_encoding::put_json(
                    connection,
                    ("canonical", id, index, Rep::CanonicalJsonV1),
                    1,
                    value,
                )?;
            }
            other => {
                super::content_encoding::put_json(
                    connection,
                    ("canonical", id, index, Rep::CanonicalJsonV1),
                    1,
                    other,
                )?;
            }
        }
    }

    Ok(())
}
pub fn index_message(
    connection: &Connection,
    message: &MessageBlock,
) -> Result<(), ConversationStoreError> {
    let key = canonical_key(connection, message.id().as_str())?;
    let id = key.as_str();
    let position: u64 = connection
        .query_row_cached(
            "SELECT position FROM message_ledger WHERE message_id=?1",
            [message.id().as_str()],
            |row| row.get(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    super::observation_membership::canonical(connection, position, message.id())?;
    super::content_encoding::put_json(
        connection,
        ("cm", id, 0, Rep::CanonicalJsonV1),
        1,
        &MessageMetadata(message),
    )?;
    match message {
        MessageBlock::User(user) => index_user_blocks(connection, user)?,
        MessageBlock::Assistant(assistant) => index_assistant_blocks(connection, assistant)?,
        MessageBlock::Tool(tool) => index_tool_blocks(connection, tool)?,
    }
    super::observation_delivery::index(connection, position, message)?;
    Ok(())
}
pub fn settle_canonical(
    connection: &Connection,
    stream: &PublicationStreamId,
    message: &MessageBlock,
    final_frames: &[PublicationFrame],
) -> Result<(), ConversationStoreError> {
    // Retain original Tool JSON independently from the canonical structural
    // Value representation. Never manufacture RawJsonUtf8 by reserializing.
    let key = canonical_key(connection, message.id().as_str())?;
    let staged = super::publication::document::frames(connection, stream)?;
    // These final suffixes were validated with the terminal marker but never
    // exposed as a live prefix. Preserve their original bytes directly in C.
    for frame in staged.iter().chain(final_frames) {
        if let PublicationPayload::ProposedToolCallArgumentsSuffix {
            block_index,
            suffix,
            ..
        } = &frame.payload
            && !suffix.is_empty()
        {
            append_canonical_raw(
                connection,
                key.as_str(),
                block_index.get(),
                suffix.as_bytes(),
            )?;
        }
    }
    Ok(())
}
pub fn settle_audit(
    connection: &Connection,
    audit: &PublicationAudit,
    frames: &[PublicationFrame],
) -> Result<(), ConversationStoreError> {
    for frame in frames {
        if let PublicationPayload::ProposedToolCallCompleted { block_index, call } = &frame.payload
        {
            super::content_encoding::put_json(
                connection,
                (
                    "audit",
                    audit.stream_id.as_str(),
                    block_index.get(),
                    Rep::CanonicalJsonV1,
                ),
                1,
                &call.arguments,
            )?;
        }
    }
    for block in &audit.content {
        let (index, representation, bytes) = match block {
            rustx_publication::PublicationAuditBlock::Text { block_index, text }
            | rustx_publication::PublicationAuditBlock::Reasoning { block_index, text }
            | rustx_publication::PublicationAuditBlock::Refusal { block_index, text } => {
                (block_index.get(), Rep::Utf8Text, text.as_bytes())
            }
            rustx_publication::PublicationAuditBlock::ProposedToolCall {
                block_index,
                arguments,
                ..
            } => (block_index.get(), Rep::RawJsonUtf8, arguments.as_bytes()),
        };
        put(
            connection,
            ("audit", audit.stream_id.as_str(), index, representation),
            1,
            bytes,
            false,
        )?;
    }
    for block in &audit.content {
        if let rustx_publication::PublicationAuditBlock::ProposedToolCall {
            block_index,
            call_id,
            tool_id,
            name,
            complete,
            ..
        } = block
        {
            super::content_encoding::put_json(
                connection,
                (
                    "audit_block_metadata",
                    audit.stream_id.as_str(),
                    block_index.get(),
                    Rep::CanonicalJsonV1,
                ),
                1,
                &AuditMetadata {
                    block_index,
                    call_id,
                    tool_id,
                    name,
                    complete,
                }
                .tagged(),
            )?;
        }
    }
    Ok(())
}

pub fn canonical_raw_arguments(
    connection: &Connection,
    messages: &[MessageBlock],
) -> Result<Vec<crate::CanonicalRawToolArguments>, ConversationStoreError> {
    let mut result = Vec::new();
    for message in messages {
        let MessageBlock::Assistant(assistant) = message else {
            continue;
        };
        let key = canonical_key(connection, assistant.id.as_str())?;
        for (index, block) in assistant.content.iter().enumerate() {
            if !matches!(block, AssistantContentBlock::ToolCall(_)) {
                continue;
            }
            let block_index = u32::try_from(index).map_err(|_| invalid())?;
            let end:Option<u64>=connection.query_row("SELECT readable_end FROM content_frontiers WHERE source_kind='canonical' AND source_id=?1 AND block_index=?2 AND representation='r' AND revision=1",params![keys::read(connection,"canonical",key.as_str())?,block_index],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
            let Some(end) = end else { continue };
            let mut bytes = Vec::new();
            let mut offset = 0;
            while offset < end {
                let next = offset
                    .checked_add(u64::from(CONTENT_READ_MAX_BYTES))
                    .ok_or_else(invalid)?
                    .min(end);
                bytes.extend(range_bytes(
                    connection,
                    ("canonical", key.as_str(), block_index, Rep::RawJsonUtf8),
                    offset,
                    next,
                )?);
                offset = next;
            }
            result.push(crate::CanonicalRawToolArguments {
                message_id: assistant.id.clone(),
                block_index: rustx_types::message::types::ContentBlockIndex::new(block_index),
                bytes,
            });
        }
    }
    Ok(result)
}
pub fn index_raw_arguments(
    connection: &Connection,
    item: &crate::CanonicalRawToolArguments,
) -> Result<(), ConversationStoreError> {
    let key = canonical_key(connection, item.message_id.as_str())?;
    put(
        connection,
        (
            "canonical",
            key.as_str(),
            item.block_index.get(),
            Rep::RawJsonUtf8,
        ),
        1,
        &item.bytes,
        false,
    )
}

pub fn index_model_name(
    connection: &Connection,
    source_sequence: u64,
    model: &str,
) -> Result<u64, ConversationStoreError> {
    super::content_encoding::put_json(
        connection,
        (
            "attempt_model",
            &source_sequence.to_string(),
            0,
            Rep::CanonicalJsonV1,
        ),
        1,
        &model,
    )
}
pub fn model_name_range(
    connection: &Connection,
    source_sequence: u64,
    offset: u64,
    end: u64,
) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
    let readable_end:u64=connection.query_row("SELECT readable_end FROM content_frontiers WHERE source_kind='attempt_model' AND source_id=?1 AND block_index=0 AND representation='j' AND revision=1",[keys::read(connection,"attempt_model",&source_sequence.to_string())?],|row|row.get(0)).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    if end > readable_end || offset > end || end - offset > u64::from(CONTENT_READ_MAX_BYTES) {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let bytes = range_bytes(
        connection,
        (
            "attempt_model",
            &source_sequence.to_string(),
            0,
            Rep::CanonicalJsonV1,
        ),
        offset,
        end,
    )?;
    Ok(crate::observation::ObservationValueChunk {
        bytes,
        end_offset: end,
        readable_end,
        next_offset: (end < readable_end).then_some(end),
    })
}

pub fn index_attempt_failure(
    connection: &Connection,
    sequence: u64,
    failure: &(impl serde::Serialize + schemars::JsonSchema),
) -> Result<u64, ConversationStoreError> {
    index_structural_value(
        connection,
        "attempt_failure",
        &format!("journal:{sequence}"),
        0,
        failure,
    )
}
pub fn attempt_failure_range(
    connection: &Connection,
    sequence: u64,
    offset: u64,
    end: u64,
) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
    let readable_end:u64=connection.query_row("SELECT readable_end FROM content_frontiers WHERE source_kind='attempt_failure' AND source_id=?1 AND block_index=0 AND representation='j' AND revision=1",[keys::read(connection,"attempt_failure",&format!("journal:{sequence}"))?],|row|row.get(0)).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
    if end > readable_end || offset > end || end - offset > u64::from(CONTENT_READ_MAX_BYTES) {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let bytes = range_bytes(
        connection,
        (
            "attempt_failure",
            &format!("journal:{sequence}"),
            0,
            Rep::CanonicalJsonV1,
        ),
        offset,
        end,
    )?;
    Ok(crate::observation::ObservationValueChunk {
        bytes,
        end_offset: end,
        readable_end,
        next_offset: (end < readable_end).then_some(end),
    })
}

/// Private native structural field layout, never a public `ContentRef` source.
/// Its owner validates source/cut identity before calling this byte primitive.
pub fn index_utf8_field(
    connection: &Connection,
    kind: &str,
    id: &str,
    field: u32,
    text: &str,
) -> Result<u64, ConversationStoreError> {
    put(
        connection,
        (kind, id, field, Rep::Utf8Text),
        1,
        text.as_bytes(),
        false,
    )?;
    Ok(text.len() as u64)
}
pub fn utf8_field_end(
    connection: &Connection,
    kind: &str,
    id: &str,
    field: u32,
) -> Result<Option<u64>, ConversationStoreError> {
    connection.query_row("SELECT readable_end FROM content_frontiers WHERE source_kind=?1 AND source_id=?2 AND block_index=?3 AND representation='t' AND revision=1",params![kind, keys::read(connection, kind, id)?,field],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))
}
pub fn utf8_field_read(
    connection: &Connection,
    kind: &str,
    id: &str,
    field: u32,
    offset: u64,
    max_bytes: u32,
) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
    let readable_end = utf8_field_end(connection, kind, id, field)?.ok_or_else(invalid)?;
    if max_bytes == 0 || max_bytes > CONTENT_READ_MAX_BYTES || offset > readable_end {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let end = offset
        .checked_add(u64::from(max_bytes))
        .filter(|end| *end <= CONTENT_SAFE_INTEGER_MAX)
        .ok_or(ConversationStoreError::InvalidContentRange)?
        .min(readable_end);
    let bytes = range_bytes(connection, (kind, id, field, Rep::Utf8Text), offset, end)?;
    Ok(crate::observation::ObservationValueChunk {
        bytes,
        end_offset: end,
        readable_end,
        next_offset: (end < readable_end).then_some(end),
    })
}
/// Encodes a borrowed native structural field into finite chunks without a whole byte buffer.
pub fn index_structural_value<T: serde::Serialize + schemars::JsonSchema>(
    connection: &Connection,
    kind: &str,
    id: &str,
    field: u32,
    value: &T,
) -> Result<u64, ConversationStoreError> {
    super::content_encoding::put_native(
        connection,
        (kind, id, field, Rep::CanonicalJsonV1),
        1,
        value,
    )
}
pub fn structural_field_read(
    connection: &Connection,
    kind: &str,
    id: &str,
    field: u32,
    offset: u64,
    max_bytes: u32,
) -> Result<crate::observation::ObservationValueChunk, ConversationStoreError> {
    let readable_end:u64=connection.query_row("SELECT readable_end FROM content_frontiers WHERE source_kind=?1 AND source_id=?2 AND block_index=?3 AND representation='j' AND revision=1",params![kind, keys::read(connection, kind, id)?,field],|row|row.get(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?.ok_or_else(invalid)?;
    if max_bytes == 0 || max_bytes > CONTENT_READ_MAX_BYTES || offset > readable_end {
        return Err(ConversationStoreError::InvalidContentRange);
    }
    let end = offset
        .checked_add(u64::from(max_bytes))
        .filter(|end| *end <= CONTENT_SAFE_INTEGER_MAX)
        .ok_or(ConversationStoreError::InvalidContentRange)?
        .min(readable_end);
    let bytes = range_bytes(
        connection,
        (kind, id, field, Rep::CanonicalJsonV1),
        offset,
        end,
    )?;
    Ok(crate::observation::ObservationValueChunk {
        bytes,
        end_offset: end,
        readable_end,
        next_offset: (end < readable_end).then_some(end),
    })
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
    let allowed=match &reference.source {
        Source::CanonicalMessageBlock {locator,..}=> {
            let position=canonical_position(connection,locator)?;
            position<=cut.ledger_through && connection.query_row("SELECT journal_position<=?2 AND (position IS NULL OR position<=?3) FROM transcript_entries WHERE ledger_position=?1",params![position,cut.read.journal,cut.read.transcript],|row|row.get::<_,bool>(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?.unwrap_or(false)
        },
        Source::DurableTranscriptAudit {stream_id,..}=>connection.query_row("SELECT position<=?2 AND journal_position<=?3 FROM transcript_entries WHERE reference_kind='publication_audit' AND reference_id=?1",params![stream_id.as_str(),cut.read.transcript,cut.read.journal],|row|row.get::<_,bool>(0)).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?.unwrap_or(false),
        Source::LivePublicationPrefix {..}=>true,
        Source::ConfigurationInstructions { journal_sequence }
        | Source::ConfigurationCatalog { journal_sequence } => *journal_sequence <= cut.read.journal,
    };
    if !allowed {
        return Err(invalid());
    }
    Ok(())
}

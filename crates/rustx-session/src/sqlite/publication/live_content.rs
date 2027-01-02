use super::{ConversationId, PublicationFrame, PublicationStreamStart, StoreError};
use crate::read_layout::canonical;
use crate::sqlite::content_metadata::PublicationMetadata;
use crate::sqlite::storage;
use crate::stream::PublicationPayload;
use base64::Engine as _;
use rustx_observation::content::{
    CONTENT_READ_MAX_BYTES, CONTENT_SAFE_INTEGER_MAX, ContentChunk, ContentRef,
    ContentRepresentation as Rep, ContentSource as Source, LiveBlockHeader, LiveBlockHeaderPage,
    PublicationContentComponent as Component,
};
use rustx_transcript::message::types::ContentBlockIndex;
use rustx_transcript::tools::types::{ToolCall, ToolCallStart};
use std::{collections::HashMap, ops::Range};

#[derive(Default)]
pub(in crate::sqlite) struct LiveContent {
    blocks: Vec<Block>,
    ordinals: HashMap<ContentBlockIndex, usize>,
    tools: Vec<usize>,
    indexed: usize,
}

pub struct OutputHead<'a> {
    pub blocks: usize,
    pub tools: usize,
    pub rows: Vec<OutputBlock<'a>>,
}

pub struct OutputBlock<'a> {
    pub opened: &'a PublicationFrame,
    pub index: ContentBlockIndex,
    pub ordinal: usize,
    pub tool_ordinal: Option<u64>,
    pub assembled: bool,
    pub preview: String,
    pub content: Vec<ContentRef>,
}

struct Block {
    index: ContentBlockIndex,
    kind: &'static str,
    opened: u64,
    tool_ordinal: Option<u64>,
    payload: ByteHistory,
    assembled: ByteHistory,
    metadata: ByteHistory,
}

#[derive(Default)]
struct ByteHistory {
    bytes: Vec<u8>,
    versions: Vec<(u64, Range<usize>)>,
}

impl ByteHistory {
    fn push(&mut self, revision: u64, bytes: &[u8], append: bool) {
        let start = if append { 0 } else { self.bytes.len() };
        self.bytes.extend_from_slice(bytes);
        self.versions.push((revision, start..self.bytes.len()));
    }

    fn through(&self, revision: u64) -> Option<(u64, &[u8])> {
        let index = self
            .versions
            .partition_point(|(version, _)| *version <= revision);
        let (version, range) = self.versions.get(index.checked_sub(1)?)?;
        Some((*version, &self.bytes[range.clone()]))
    }
}

fn invalid() -> StoreError {
    StoreError::InvalidReference("publication content source unavailable".into())
}

pub(super) fn stream_source(
    start: &PublicationStreamStart,
    block: ContentBlockIndex,
    component: Component,
) -> Source {
    Source::LivePublicationPrefix {
        component,
        stream_id: start.stream_id.clone(),
        message_id: start.message_id.clone(),
        attempt_id: start.attempt_id.clone(),
        turn_id: start.turn_id.clone(),
        publication_request_id: start.request_id.clone(),
        block_index: block,
    }
}

pub(super) fn verify_source(
    start: &PublicationStreamStart,
    source: &Source,
) -> Result<(ContentBlockIndex, Component), StoreError> {
    let Source::LivePublicationPrefix {
        block_index,
        component,
        ..
    } = source
    else {
        return Err(invalid());
    };
    if *source != stream_source(start, *block_index, *component) {
        return Err(invalid());
    }
    Ok((*block_index, *component))
}

fn encode_json(value: &impl serde::Serialize) -> Result<Vec<u8>, StoreError> {
    let mut bytes = Vec::new();
    canonical::to_writer(&mut bytes, value).map_err(|error| storage(error.to_string()))?;
    Ok(bytes)
}

struct Update<'a> {
    block: ContentBlockIndex,
    kind: &'static str,
    payload: &'a [u8],
    assembled: Option<Vec<u8>>,
    metadata: Option<Vec<u8>>,
}

impl<'a> Update<'a> {
    fn from_payload(payload: &'a PublicationPayload) -> Result<Option<Self>, StoreError> {
        let (block, kind, suffix) = match payload {
            PublicationPayload::TextSuffix {
                block_index,
                suffix,
            } => (block_index, "text", suffix),
            PublicationPayload::ReasoningSuffix {
                block_index,
                suffix,
            } => (block_index, "reasoning", suffix),
            PublicationPayload::RefusalSuffix {
                block_index,
                suffix,
            } => (block_index, "refusal", suffix),
            PublicationPayload::ProposedToolCallArgumentsSuffix {
                block_index,
                suffix,
                ..
            } => (block_index, "tool_call", suffix),
            PublicationPayload::ProposedToolCallStarted {
                block_index,
                call: ToolCallStart { id, tool_id, name },
            } => {
                return Ok(Some(Self::tool(
                    *block_index,
                    &PublicationMetadata { id, tool_id, name },
                    None,
                )?));
            }
            PublicationPayload::ProposedToolCallCompleted {
                block_index,
                call:
                    ToolCall {
                        id,
                        tool_id,
                        name,
                        arguments,
                        ..
                    },
            } => {
                return Ok(Some(Self::tool(
                    *block_index,
                    &PublicationMetadata { id, tool_id, name },
                    Some(encode_json(arguments)?),
                )?));
            }
            PublicationPayload::TerminalOnly => return Ok(None),
        };
        Ok(Some(Self {
            block: *block,
            kind,
            payload: suffix.as_bytes(),
            assembled: None,
            metadata: None,
        }))
    }

    fn tool(
        block: ContentBlockIndex,
        metadata: &PublicationMetadata<'_>,
        assembled: Option<Vec<u8>>,
    ) -> Result<Self, StoreError> {
        Ok(Self {
            block,
            kind: "tool_call",
            payload: &[],
            assembled,
            metadata: Some(encode_json(&metadata.tagged())?),
        })
    }
}

impl LiveContent {
    pub(super) fn load(
        connection: &super::Connection,
        start: &PublicationStreamStart,
    ) -> Result<Self, StoreError> {
        let mut content = Self::default();
        for frame in super::chunks::frames(connection, start)? {
            content.index(&frame)?;
        }
        Ok(content)
    }

    pub(super) fn index(&mut self, frame: &PublicationFrame) -> Result<(), StoreError> {
        let revision = frame.sequence + 1;
        let update = Update::from_payload(&frame.payload)?;
        self.indexed += 1;
        let Some(update) = update else { return Ok(()) };
        let ordinal = *self.ordinals.entry(update.block).or_insert_with(|| {
            let ordinal = self.blocks.len();
            let tool_ordinal = (update.kind == "tool_call").then(|| {
                let index = self.tools.len();
                self.tools.push(ordinal);
                index as u64
            });
            self.blocks.push(Block {
                kind: update.kind,
                index: update.block,
                opened: revision,
                tool_ordinal,
                payload: ByteHistory::default(),
                assembled: ByteHistory::default(),
                metadata: ByteHistory::default(),
            });
            ordinal
        });
        let block = &mut self.blocks[ordinal];
        if let Some(bytes) = update.assembled {
            block.assembled.push(revision, &bytes, false);
        } else {
            block.payload.push(revision, update.payload, true);
        }
        if let Some(bytes) = update.metadata {
            block.metadata.push(revision, &bytes, false);
        }
        Ok(())
    }

    pub(super) fn indexed(&self) -> usize {
        self.indexed
    }

    pub(super) fn head<'a>(
        &self,
        output: &'a super::ReleasedOutput,
        through: u64,
        limit: usize,
        preview_bytes: usize,
    ) -> Result<OutputHead<'a>, StoreError> {
        let blocks = self.blocks.partition_point(|b| b.opened <= through);
        let tools = self
            .tools
            .partition_point(|&i| self.blocks[i].opened <= through);
        let visible = 0..limit.min(blocks);
        let extra = self.tools[..limit.min(tools)]
            .iter()
            .copied()
            .filter(|&i| i >= limit);
        let rows = visible
            .chain(extra)
            .map(|ordinal| {
                let block = &self.blocks[ordinal];
                let (_, bytes) = block.payload.through(through).unwrap_or_default();
                let open = output.frame(block.opened - 1).ok_or_else(invalid)?;
                let prefix = &bytes[..preview_bytes.min(bytes.len())];
                let preview = match std::str::from_utf8(prefix) {
                    Ok(value) => value,
                    Err(e) if e.error_len().is_none() => {
                        std::str::from_utf8(&prefix[..e.valid_up_to()]).expect("valid prefix")
                    }
                    Err(_) => return Err(invalid()),
                };
                Ok(OutputBlock {
                    opened: open,
                    index: block.index,
                    ordinal,
                    tool_ordinal: block.tool_ordinal,
                    assembled: block.assembled.through(through).is_some(),
                    preview: preview.to_owned(),
                    content: block.references(output.conversation(), output.start(), through),
                })
            })
            .collect::<Result<_, StoreError>>()?;
        Ok(OutputHead {
            blocks,
            tools,
            rows,
        })
    }

    fn bytes(
        &self,
        start: &PublicationStreamStart,
        source: &Source,
        rep: Rep,
        through: u64,
    ) -> Result<Option<(u64, &[u8])>, StoreError> {
        let (block, component) = verify_source(start, source)?;
        let bytes = self.ordinals.get(&block).and_then(|&ordinal| {
            let block = &self.blocks[ordinal];
            let history = match (component, rep) {
                (Component::BlockMetadata, Rep::CanonicalJsonV1) => &block.metadata,
                (Component::Payload, Rep::CanonicalJsonV1) => &block.assembled,
                (Component::Payload, rep) if rep == block.payload_representation() => {
                    &block.payload
                }
                _ => return None,
            };
            history.through(through)
        });
        Ok(bytes)
    }

    pub(in crate::sqlite) fn descriptor(
        &self,
        conversation: &ConversationId,
        start: &PublicationStreamStart,
        source: &Source,
        representation: Rep,
        revision: Option<u64>,
    ) -> Result<Option<ContentRef>, StoreError> {
        let through = revision.unwrap_or(CONTENT_SAFE_INTEGER_MAX);
        if through > CONTENT_SAFE_INTEGER_MAX {
            return Err(invalid());
        }
        Ok(self
            .bytes(start, source, representation, through)?
            .filter(|(actual, _)| revision.is_none_or(|expect| expect == *actual))
            .map(|(content_revision, bytes)| ContentRef {
                conversation_id: conversation.clone(),
                source: source.clone(),
                representation,
                content_revision,
                readable_end: bytes.len() as u64,
            }))
    }

    pub(in crate::sqlite) fn read(
        &self,
        conversation: &ConversationId,
        start: &PublicationStreamStart,
        reference: &ContentRef,
        offset: u64,
        limit: u32,
    ) -> Result<ContentChunk, StoreError> {
        let (_, bytes) = self
            .bytes(
                start,
                &reference.source,
                reference.representation,
                reference.content_revision,
            )?
            .filter(|(revision, bytes)| {
                reference.conversation_id == *conversation
                    && *revision == reference.content_revision
                    && bytes.len() as u64 == reference.readable_end
            })
            .ok_or_else(invalid)?;
        if offset > reference.readable_end || limit == 0 || limit > CONTENT_READ_MAX_BYTES {
            return Err(StoreError::InvalidContentRange);
        }
        let end = (offset + u64::from(limit)).min(reference.readable_end);
        let from = usize::try_from(offset).map_err(|_| invalid())?;
        let to = usize::try_from(end).map_err(|_| invalid())?;
        Ok(ContentChunk {
            content_ref: reference.clone(),
            offset,
            end_offset: end,
            readable_end: reference.readable_end,
            data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes[from..to]),
            next_offset: (end < reference.readable_end).then_some(end),
            complete: end == reference.readable_end,
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the page uses one source and a finite window"
    )]
    pub(in crate::sqlite) fn headers(
        &self,
        conversation: &ConversationId,
        start: &PublicationStreamStart,
        source: &Source,
        through: u64,
        offset: u64,
        limit: usize,
        tools: bool,
    ) -> Result<LiveBlockHeaderPage, StoreError> {
        verify_source(start, source)?;
        if limit == 0
            || limit > 32
            || offset > u64::from(u32::MAX)
            || through > CONTENT_SAFE_INTEGER_MAX
        {
            return Err(invalid());
        }
        let block = |ordinal| &self.blocks[if tools { self.tools[ordinal] } else { ordinal }];
        let total = if tools {
            self.tools
                .partition_point(|&ordinal| self.blocks[ordinal].opened <= through)
        } else {
            self.blocks.partition_point(|block| block.opened <= through)
        };
        let offset = usize::try_from(offset).map_err(|_| invalid())?;
        let end = total.min(offset.saturating_add(limit));
        let headers = (offset..end)
            .map(|ordinal| {
                let block = block(ordinal);
                LiveBlockHeader {
                    position: ordinal as u64,
                    block_index: block.index,
                    kind: block.kind.into(),
                    assembled: block.assembled.through(through).is_some(),
                    content: block.references(conversation, start, through),
                }
            })
            .collect();
        Ok(LiveBlockHeaderPage {
            total: total as u64,
            headers,
            next_offset: (end < total).then_some(end as u64),
        })
    }
}

impl Block {
    fn payload_representation(&self) -> Rep {
        if self.kind == "tool_call" {
            Rep::RawJsonUtf8
        } else {
            Rep::Utf8Text
        }
    }

    fn references(
        &self,
        conversation: &ConversationId,
        start: &PublicationStreamStart,
        through: u64,
    ) -> Vec<ContentRef> {
        [
            (
                Component::Payload,
                self.payload_representation(),
                &self.payload,
            ),
            (Component::Payload, Rep::CanonicalJsonV1, &self.assembled),
            (
                Component::BlockMetadata,
                Rep::CanonicalJsonV1,
                &self.metadata,
            ),
        ]
        .into_iter()
        .filter_map(|(component, representation, history)| {
            let (content_revision, bytes) = history.through(through)?;
            Some(ContentRef {
                conversation_id: conversation.clone(),
                source: stream_source(start, self.index, component),
                representation,
                content_revision,
                readable_end: bytes.len() as u64,
            })
        })
        .collect()
    }
}

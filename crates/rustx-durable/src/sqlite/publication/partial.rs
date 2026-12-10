//! Assemble the committed prefix of an interrupted generation.

use std::collections::{BTreeMap, HashMap};

use rustx_publication::{PublicationFrame, PublicationPayload};
use rustx_types::message::content::TextBlock;
use rustx_types::message::types::{
    AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, ReasoningBlock, RefusalBlock,
};
use rustx_types::runtime::identity::MessageId;
use rustx_types::tools::types::ToolCall;

use crate::CanonicalRawToolArguments;

pub(super) fn message(
    id: &MessageId,
    frames: Vec<PublicationFrame>,
) -> Option<(AssistantMessageBlock, Vec<CanonicalRawToolArguments>)> {
    let mut blocks = BTreeMap::new();
    let mut arguments = HashMap::<_, String>::new();
    for frame in frames {
        match frame.payload {
            PublicationPayload::TextSuffix {
                block_index,
                suffix,
            } => {
                let block = blocks.entry(block_index).or_insert_with(|| {
                    AssistantContentBlock::Text(TextBlock {
                        text: String::new(),
                    })
                });
                if let AssistantContentBlock::Text(block) = block {
                    block.text.push_str(&suffix);
                }
            }
            PublicationPayload::ReasoningSuffix {
                block_index,
                suffix,
            } => {
                let block = blocks.entry(block_index).or_insert_with(|| {
                    AssistantContentBlock::Reasoning(ReasoningBlock {
                        origin: None,
                        text: None,
                        provider_state: None,
                    })
                });
                if let AssistantContentBlock::Reasoning(block) = block {
                    block.text.get_or_insert_default().push_str(&suffix);
                }
            }
            PublicationPayload::RefusalSuffix {
                block_index,
                suffix,
            } => {
                let block = blocks.entry(block_index).or_insert_with(|| {
                    AssistantContentBlock::Refusal(RefusalBlock {
                        text: String::new(),
                    })
                });
                if let AssistantContentBlock::Refusal(block) = block {
                    block.text.push_str(&suffix);
                }
            }
            PublicationPayload::ProposedToolCallStarted { block_index, call } => {
                blocks.insert(
                    block_index,
                    AssistantContentBlock::ToolCall(ToolCall {
                        id: call.id,
                        tool_id: call.tool_id,
                        name: call.name,
                        arguments: serde_json::Value::Null,
                        arguments_error: None,
                    }),
                );
            }
            PublicationPayload::ProposedToolCallArgumentsSuffix {
                block_index,
                suffix,
                ..
            } => {
                arguments.entry(block_index).or_default().push_str(&suffix);
            }
            PublicationPayload::ProposedToolCallCompleted { block_index, call } => {
                blocks.insert(block_index, AssistantContentBlock::ToolCall(call));
            }
            PublicationPayload::TerminalOnly => {}
        }
    }
    if blocks.is_empty() {
        return None;
    }
    let mut raw = Vec::new();
    let mut content = Vec::with_capacity(blocks.len());
    for (index, block) in blocks {
        if matches!(block, AssistantContentBlock::ToolCall(_))
            && let Some(bytes) = arguments.remove(&index)
            && !bytes.is_empty()
        {
            raw.push(CanonicalRawToolArguments {
                message_id: id.clone(),
                block_index: ContentBlockIndex::new(
                    u32::try_from(content.len()).expect("bounded by original block indices"),
                ),
                bytes: bytes.into_bytes(),
            });
        }
        content.push(block);
    }
    Some((
        AssistantMessageBlock {
            id: id.clone(),
            aborted: true,
            content,
        },
        raw,
    ))
}

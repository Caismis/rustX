use super::{Connection, MessageBlock, StoreError, storage};
use crate::sqlite::statements::FixedStatements;
use rustx_observation::bounded::bounded_bytes;
use rustx_transcript::message::types::{
    AssistantContentBlock as Assistant, UserContentBlock as User,
};
use rustx_transcript::tools::types::ToolResultContent as Tool;

pub(in crate::sqlite) fn load(
    connection: &Connection,
    position: u64,
) -> Result<MessageBlock, StoreError> {
    let (id, body): (String, String) = connection
        .query_row_cached(
            "SELECT message_id,resolved_message_json FROM canonical_messages WHERE message_ordinal=?1",
            [position],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    decode(&id, &body)
}

pub(super) fn decode(id: &str, body: &str) -> Result<MessageBlock, StoreError> {
    let message: MessageBlock = crate::sqlite::decode(body, "Ledger message")?;
    if message.id().as_str() != id {
        return Err(storage("canonical block owner differs from Ledger message"));
    }
    Ok(message)
}

pub(in crate::sqlite) fn count(message: &MessageBlock) -> usize {
    match message {
        MessageBlock::User(value) => value.content.len(),
        MessageBlock::Assistant(value) => value.content.len(),
        MessageBlock::Tool(value) => value.result.content.len(),
    }
}

type BlockShape = (
    &'static str,
    &'static [&'static str],
    Option<serde_json::Value>,
);

pub(in crate::sqlite) fn shape(message: &MessageBlock, index: usize) -> Option<BlockShape> {
    let (kind, fields, bytes): (_, &[_], _) = match message {
        MessageBlock::User(message) => {
            let block = message.content.get(index)?;
            let (kind, fields): (_, &[_]) = match block {
                User::Text(_) => ("text", &["text"]),
                User::RuntimeArchive(_) => ("runtime_archive", &["text"]),
                User::Image(_) => ("image", &[]),
                User::File(_) => ("file", &[]),
                User::UploadedFile(_) => ("uploaded_file", &[]),
            };
            (kind, fields, bounded_bytes(block, 1024))
        }
        MessageBlock::Assistant(message) => {
            let block = message.content.get(index)?;
            let (kind, fields): (_, &[_]) = match block {
                Assistant::Text(_) => ("text", &["text"]),
                Assistant::Reasoning(_) => ("reasoning", &["text"]),
                Assistant::Refusal(_) => ("refusal", &["text"]),
                Assistant::ToolCall(_) => ("tool_call", &["arguments"]),
                Assistant::Image(_) => ("image", &[]),
            };
            (kind, fields, bounded_bytes(block, 1024))
        }
        MessageBlock::Tool(message) => {
            let block = message.result.content.get(index)?;
            let (kind, fields): (_, &[_]) = match block {
                Tool::Text(_) => ("text", &["text"]),
                Tool::Json { .. } => ("json", &["value"]),
                Tool::Image(_) => ("image", &[]),
                Tool::File(_) => ("file", &[]),
            };
            (kind, fields, bounded_bytes(block, 1024))
        }
    };
    Some((
        kind,
        fields,
        bytes.map(|bytes| serde_json::from_slice(&bytes).expect("serialized block")),
    ))
}

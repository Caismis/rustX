//! The excluded boundary belongs to the fork, outside its canonical ledger.
use super::{
    CONTENT_READ_MAX_BYTES, CanonicalContentComponent, CanonicalContentLocator, Connection,
    ContentBlockIndex, ContentRef, ConversationId, Rep, Source, StoreError, UserContentBlock,
    invalid, pages,
};
use crate::sqlite::{
    SessionReader,
    canonical::{EditorBlock, ForkEditor},
};
use rustx_transcript::message::content::UploadedFileRef;

#[derive(serde::Serialize, serde::Deserialize)]
struct Header {
    source: ConversationId,
    next: Option<u32>,
    upload: Option<UploadedFileRef>,
}

pub(in crate::sqlite) fn store(
    connection: &Connection,
    editor: &ForkEditor,
) -> Result<(), StoreError> {
    for (index, block) in editor.blocks.iter().enumerate() {
        let next = (index + 1 < editor.blocks.len())
            .then(|| u32::try_from(index + 1))
            .transpose()
            .map_err(|_| invalid())?;
        let upload = match block {
            UserContentBlock::Text(text) => {
                pages::store(
                    connection,
                    &format!("editor/{index}/text"),
                    text.text.as_bytes(),
                )?;
                None
            }
            UserContentBlock::UploadedFile(file) => Some(file.clone()),
            _ => return Err(invalid()),
        };
        let header = Header {
            source: editor.source.clone(),
            next,
            upload,
        };
        pages::store(
            connection,
            &format!("editor/{index}"),
            &super::canonical_json(&header)?,
        )?;
    }
    Ok(())
}

impl SessionReader {
    pub fn fork_editor_block(
        &self,
        locator: CanonicalContentLocator,
        index: u32,
        offset: u64,
        max_bytes: u32,
    ) -> Result<(EditorBlock, Option<u32>), StoreError> {
        self.read_transaction(|connection| {
            let header =
                pages::lookup(connection, &format!("editor/{index}"))?.ok_or_else(invalid)?;
            let len = header.len();
            if len > u64::from(CONTENT_READ_MAX_BYTES) {
                return Err(invalid());
            }
            let header: Header = serde_json::from_slice(&header.range(connection, 0, len)?)
                .map_err(|_| invalid())?;
            if let Some(file) = header.upload {
                if offset != 0 {
                    return Err(StoreError::InvalidContentRange);
                }
                return Ok((EditorBlock::Upload(file), header.next));
            }
            let text =
                pages::lookup(connection, &format!("editor/{index}/text"))?.ok_or_else(invalid)?;
            let readable_end = text.len();
            if offset > readable_end || max_bytes == 0 || max_bytes > CONTENT_READ_MAX_BYTES {
                return Err(StoreError::InvalidContentRange);
            }
            let end_offset = (offset + u64::from(max_bytes)).min(readable_end);
            let bytes = text.range(connection, offset, end_offset)?;
            let reference = ContentRef {
                conversation_id: header.source,
                source: Source::CanonicalMessageBlock {
                    component: CanonicalContentComponent::Payload,
                    locator,
                    block_index: ContentBlockIndex::new(index),
                },
                representation: Rep::Utf8Text,
                content_revision: 1,
                readable_end,
            };
            let chunk = super::chunk(reference, offset, end_offset, &bytes);
            Ok((EditorBlock::Text(chunk), header.next))
        })
    }
}

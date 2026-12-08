//! Reuse only one transaction's successful original descriptor capture. The
//! original body and every public byte budget still have one authoritative path.
#[cfg(any(test, feature = "test-hooks"))]
use super::PUBLICATION_CAPTURE_WORK;
use super::{
    Connection, ConversationStoreError, MessageBlock, OptionalExtension, PublicationHeader,
    identity, message_header_bytes, params, storage,
};
use crate::sqlite::statements::FixedStatements;

impl PublicationHeader {
    pub fn rebind(
        mut self,
        connection: &Connection,
        message: &MessageBlock,
        position: u64,
    ) -> Result<(), ConversationStoreError> {
        let MessageBlock::Assistant(_) = message else {
            return Err(storage("publication display must be an Assistant"));
        };
        if self.header.ledger_position != Some(position)
            || self
                .header
                .identity
                .as_ref()
                .is_some_and(|id| id != message.id())
        {
            return Err(storage(
                "publication display changed its native Ledger owner",
            ));
        }
        let conversation = identity(connection)?;
        for binding in self.header.content.iter_mut().take(self.captured_bindings) {
            if binding
                .path
                .last()
                .is_some_and(|field| field == "arguments")
            {
                let raw = crate::sqlite::content::descriptor(
                    connection,
                    &conversation,
                    &binding.content_ref.source,
                    rustx_types::observation::content::ContentRepresentation::RawJsonUtf8,
                )?;
                // Match canonical_bindings' original eager integrity check of
                // the structural representation even when raw bytes exist.
                let structural = crate::sqlite::content::descriptor(
                    connection,
                    &conversation,
                    &binding.content_ref.source,
                    binding.content_ref.representation,
                )?;
                binding.content_ref = raw
                    .or(structural)
                    .ok_or_else(|| storage("canonical descriptor missing native byte index"))?
                    .into();
            }
        }
        self.header.transcript_cursor = connection
            .query_row_cached(
                "SELECT position FROM conversation_entries WHERE message_id=?1 AND transcript_kind='message'",
                [message.id().as_str()],
                |row| row.get::<_, u64>(0),
            )
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?
            .map(crate::TranscriptCursor::new);
        let bytes = message_header_bytes(&mut self.header)?;
        let actual: Option<Vec<u8>> = connection.query_row_cached(
            "SELECT header_json FROM conversation_entries WHERE message_id=?1 AND message_ordinal=?2 AND header_json IS NOT NULL",
            params![message.id().as_str(),position], |row|row.get(0),
        ).optional().map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        if actual.as_deref() != Some(bytes.as_slice()) {
            connection
                .execute_cached(
                    "UPDATE entries SET header_json=?3 WHERE conversation_id=rustx_conversation_row() AND message_id=?1 AND message_ordinal=?2",
                    params![message.id().as_str(), position, bytes],
                )
                .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        }
        #[cfg(any(test, feature = "test-hooks"))]
        PUBLICATION_CAPTURE_WORK.with(|work| {
            let (messages, reused) = work.get();
            work.set((messages, reused + 1));
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests;

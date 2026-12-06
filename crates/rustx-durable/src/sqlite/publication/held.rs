//! The open generation's readable content and uncommitted suffix.
use super::{
    Connection, ConversationId, ConversationStoreError, PublicationFrame, PublicationStreamStart,
    SqliteConversationStore, Transaction, configuration, document, ensure_publication_stream_tx,
    live_content::LiveContent, persist_publication_progress_tx, prepare_publication_frames_tx,
    storage,
};
use rustx_types::observation::content::ContentSource;
use std::sync::Mutex;

pub(in crate::sqlite) struct HeldPublication {
    start: PublicationStreamStart,
    content: LiveContent,
    pub(in crate::sqlite) pending: Vec<PublicationFrame>,
    next: u64,
}

impl HeldPublication {
    pub(super) fn load(
        connection: &Connection,
        conversation: &ConversationId,
        start: &PublicationStreamStart,
    ) -> Result<Self, ConversationStoreError> {
        Ok(Self {
            start: start.clone(),
            content: LiveContent::load(connection, conversation, start)?,
            pending: Vec::new(),
            next: document::next_frame(connection, &start.stream_id)?,
        })
    }

    pub(super) fn hold(
        &mut self,
        conversation: &ConversationId,
        start: &PublicationStreamStart,
        frames: &[PublicationFrame],
    ) -> Result<(Vec<rustx_publication::PublicationFrameReceipt>, bool), ConversationStoreError>
    {
        let began = self.pending.is_empty();
        let mut next = self.next;
        for frame in frames {
            if start != &self.start
                || frame.stream_id != start.stream_id
                || frame.message_id != start.message_id
                || frame.sequence != next
            {
                return Err(ConversationStoreError::PublicationViolation(
                    "held frames do not continue the open generation".into(),
                ));
            }
            next = next
                .checked_add(1)
                .ok_or_else(|| storage("publication sequence exhausted"))?;
        }
        let receipts = self.content.apply(conversation, start, frames)?;
        self.pending.extend_from_slice(frames);
        self.next = next;
        Ok((receipts, began))
    }

    pub(in crate::sqlite) fn persist(
        &self,
        tx: &Transaction<'_>,
        conversation: &ConversationId,
    ) -> Result<(), ConversationStoreError> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let stream = ensure_publication_stream_tx(
            &mut configuration::Validation::new(tx),
            conversation,
            &self.start,
        )?;
        if stream.terminal_sequence.is_some() || stream.settlement.is_some() {
            return Err(ConversationStoreError::PublicationViolation(
                "held generation already closed".into(),
            ));
        }
        let progress = prepare_publication_frames_tx(tx, &self.pending)?;
        persist_publication_progress_tx(tx, &progress)?;
        document::append(tx, conversation, &self.start.stream_id, &self.pending)
    }

    pub(in crate::sqlite) fn matches(&self, start: &PublicationStreamStart) -> bool {
        self.start == *start
    }
}

/// Retire only the prefix proven committed after SQLite released the transaction.
/// A rollback leaves it available to the next writer and the generation timer.
pub(in crate::sqlite) fn retire_committed_prefix(
    held: &Mutex<Option<HeldPublication>>,
    connection: &Connection,
) -> Result<(), ConversationStoreError> {
    let mut held = held.lock().expect("held publication");
    let Some(live) = held.as_mut() else {
        return Ok(());
    };
    if let Some(record) = document::read(connection, &live.start.stream_id)? {
        if record.settlement.is_some() || record.terminal_sequence.is_some() {
            *held = None;
        } else {
            let next = document::next_frame(connection, &live.start.stream_id)?;
            let count = live.pending.partition_point(|frame| frame.sequence < next);
            live.pending.drain(..count);
        }
    }
    Ok(())
}

impl SqliteConversationStore {
    pub(in crate::sqlite) fn read_live_content<T>(
        &self,
        source: &ContentSource,
        read: impl FnOnce(&LiveContent, &PublicationStreamStart) -> Result<T, ConversationStoreError>,
    ) -> Result<T, ConversationStoreError> {
        let unavailable = || {
            ConversationStoreError::InvalidReference(
                "publication content source unavailable".into(),
            )
        };
        let ContentSource::LivePublicationPrefix { stream_id, .. } = source else {
            return Err(unavailable());
        };
        {
            let held = self.conn.held_publication.lock().expect("held publication");
            if let Some(live) = held
                .as_ref()
                .filter(|live| live.start.stream_id == *stream_id)
            {
                return read(&live.content, &live.start);
            }
        }
        self.read_transaction(|tx| {
            let record = document::read(tx, stream_id)?
                .filter(|record| record.settlement.is_none())
                .ok_or_else(unavailable)?;
            super::live_content::verify_source(&record.start, source)?;
            let content = LiveContent::load(tx, &self.conversation_id, &record.start)?;
            read(&content, &record.start)
        })
    }
}

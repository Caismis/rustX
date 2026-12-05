//! The open generation's readable content index and its uncommitted prefix.
use super::{
    Connection, ConversationId, ConversationStoreError, FixedStatements, PublicationFrame,
    PublicationStreamStart, SqliteConversationStore, Transaction, content,
    ensure_publication_stream_tx, native_request, params, stage_frames_tx, storage,
};
use rustx_types::observation::content::ContentSource;
use std::sync::Mutex;

pub(in crate::sqlite) struct HeldPublication {
    start: PublicationStreamStart,
    index: Connection,
    pub(in crate::sqlite) pending: Vec<PublicationFrame>,
    next: u64,
}

impl HeldPublication {
    pub(super) fn new(start: &PublicationStreamStart) -> Result<Self, ConversationStoreError> {
        let index = Connection::open_in_memory().map_err(|e| storage(e.to_string()))?;
        index
            .execute_batch(include_str!("../live_content.sql"))
            .map_err(|e| storage(e.to_string()))?;
        content::register_tail_function(&index)?;
        index
            .execute(
                "INSERT INTO publication_streams
                 (stream_id,attempt_id,turn_id,request_id,message_id,next_frame_sequence)
                 VALUES(?1,?2,?3,?4,?5,0)",
                params![
                    start.stream_id.as_str(),
                    start.attempt_id.as_str(),
                    start.turn_id.as_str(),
                    start.request_id.as_str(),
                    start.message_id.as_str(),
                ],
            )
            .map_err(|e| storage(e.to_string()))?;
        Ok(Self {
            start: start.clone(),
            index,
            pending: Vec::new(),
            next: 0,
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
        let tx = self
            .index
            .transaction()
            .map_err(|e| storage(e.to_string()))?;
        let mut receipts = Vec::with_capacity(frames.len());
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
            content::index_frame(&tx, frame)?;
            receipts.push(content::frame_receipt(&tx, conversation, start, frame)?);
        }
        tx.commit().map_err(|e| storage(e.to_string()))?;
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
            &mut native_request::Validation::new(tx),
            conversation,
            &self.start,
        )?;
        if stream.terminal_sequence.is_some() || stream.settlement.is_some() {
            return Err(ConversationStoreError::PublicationViolation(
                "held generation already closed".into(),
            ));
        }
        stage_frames_tx(tx, &self.pending, conversation)?;
        Ok(())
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
    let state = connection.query_row_cached(
        "SELECT next_frame_sequence, settlement IS NOT NULL OR terminal_sequence IS NOT NULL
         FROM publication_streams WHERE stream_id=?1",
        [live.start.stream_id.as_str()],
        |row| Ok((row.get::<_, u64>(0)?, row.get::<_, bool>(1)?)),
    );
    match state {
        Ok((_, true)) => *held = None,
        Ok((next, false)) => {
            let count = live.pending.partition_point(|frame| frame.sequence < next);
            live.pending.drain(..count);
        }
        // Before the first checkpoint the stream exists only in memory.
        Err(rusqlite::Error::QueryReturnedNoRows) => {}
        Err(error) => return Err(storage(format!("held publication retirement: {error}"))),
    }
    Ok(())
}

impl SqliteConversationStore {
    pub(in crate::sqlite) fn read_publication_content<T>(
        &self,
        source: &ContentSource,
        read: impl FnOnce(&Connection) -> Result<T, ConversationStoreError>,
    ) -> Result<T, ConversationStoreError> {
        if let ContentSource::LivePublicationPrefix { stream_id, .. } = source {
            let held = self.conn.held_publication.lock().expect("held publication");
            if let Some(live) = held
                .as_ref()
                .filter(|live| live.start.stream_id == *stream_id)
            {
                return read(&live.index);
            }
        }
        self.read_transaction(|tx| read(tx))
    }
}

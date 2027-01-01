use super::super::store::CommittedBatch;
use super::super::types::{ExtractedSearchDocument, ToolOccurrenceAnchor};
use super::{
    BackfillPassReport, BatchApplyOutcome, ConversationId, ConversationSearchIndex,
    MessageObserver, PhysicalMessageRecord, PoisonError, SearchError, SessionId,
    excluded_recall_tool_occurrence, extract_documents,
};
use rustx_transcript::message::types::MessageBlock;
use rustx_transcript::tools::types::CODE_MODE_TOOL_ID;
use std::sync::{Mutex, Weak, atomic::Ordering};

pub(super) enum PendingIndex {
    Scan,
    Committed {
        after: u64,
        records: Vec<PhysicalMessageRecord>,
        fresh_root: bool,
    },
}

struct Follower {
    index: Weak<ConversationSearchIndex>,
    session: SessionId,
    conversation: ConversationId,
    previous: Mutex<(u64, u64)>,
}

/// Forwards accepted messages from one writer to the background index.
///
/// # Errors
/// Returns an error if this writer already has a physical message consumer.
pub fn arm_search_indexing(
    index: Weak<ConversationSearchIndex>,
    session: SessionId,
    conversation: ConversationId,
    store: &rustx_session::Session,
) -> Result<(), rustx_session::StoreError> {
    store.observe_messages(Follower {
        index,
        session,
        conversation,
        previous: Mutex::default(),
    })
}

impl Follower {
    fn advance(&self, entry: u64, ordinal: u64) -> (u64, u64) {
        let mut previous = self.previous.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *previous, (entry, ordinal))
    }

    fn enqueue(&self, update: PendingIndex) {
        use std::collections::btree_map::Entry;
        let Some(index) = self.index.upgrade() else {
            return;
        };
        let mut dirty = index.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        match dirty.entry((self.session.clone(), self.conversation.clone())) {
            Entry::Vacant(slot) => {
                slot.insert(update);
            }
            Entry::Occupied(mut slot) => match (slot.get_mut(), update) {
                (
                    PendingIndex::Committed { records, .. },
                    PendingIndex::Committed {
                        records: more,
                        after,
                        ..
                    },
                ) if records.last().is_some_and(|item| item.entry_id == after)
                    && records.len() + more.len()
                        <= rustx_session::presentation::JOURNAL_WINDOW =>
                {
                    records.extend(more);
                }
                _ => {
                    slot.insert(PendingIndex::Scan);
                }
            },
        }
        index.backfill_complete.store(false, Ordering::Release);
        drop(dirty);
        index.wake.notify_one();
    }
}

impl MessageObserver for Follower {
    fn committed(&self, records: Vec<PhysicalMessageRecord>, root: bool) {
        let Some(last) = records.last() else {
            return;
        };
        let (after, ordinal) = self.advance(last.entry_id, last.message_ordinal);
        let first = records[0].message_ordinal == 1;
        // The programmatic child list is authoritative for excluding recall tools.
        if ordinal+1 != records[0].message_ordinal
            || records.iter().any(|record| {
                matches!(&record.message, MessageBlock::Tool(tool) if tool.tool_id.as_str() == CODE_MODE_TOOL_ID)
            })
        {
            self.enqueue(PendingIndex::Scan);
        } else {
            self.enqueue(PendingIndex::Committed {
                after,
                records,
                fresh_root: root && first,
            });
        }
    }

    fn gap(&self, through: u64, ordinal: u64) {
        self.advance(through, ordinal);
        self.enqueue(PendingIndex::Scan);
    }
}

pub(super) fn extract_batch(
    session: &SessionId,
    records: &[PhysicalMessageRecord],
) -> (Vec<ExtractedSearchDocument>, Vec<ToolOccurrenceAnchor>) {
    let mut documents = Vec::new();
    let mut excluded = Vec::new();
    for record in records {
        if let Some(occurrence) = excluded_recall_tool_occurrence(record) {
            excluded.push(occurrence);
        } else {
            documents.extend(extract_documents(session, record));
        }
    }
    (documents, excluded)
}

impl ConversationSearchIndex {
    pub(super) fn apply_committed(
        &self,
        session_id: &SessionId,
        conversation_id: &ConversationId,
        after_entry_id: u64,
        records: &[PhysicalMessageRecord],
        fresh_root: bool,
        report: &mut BackfillPassReport,
    ) -> Result<bool, SearchError> {
        if !self.is_session_live(session_id) {
            return Ok(true);
        }
        let (documents, excluded) = extract_batch(session_id, records);
        let batch = CommittedBatch {
            session_id,
            conversation_id,
            after_entry_id,
            examined_through: records.last().expect("committed entries").entry_id,
            documents: &documents,
            excluded_tool_occurrences: &excluded,
            fresh_root,
        };
        match self.with_writer(None, |store| {
            store.apply_committed_batch(batch, |id| self.is_session_live(id))
        })? {
            BatchApplyOutcome::Applied {
                inserted_documents,
                revision,
                ..
            } => {
                report.documents_inserted += inserted_documents;
                report.revision = Some(revision);
                Ok(true)
            }
            BatchApplyOutcome::SessionDeleted | BatchApplyOutcome::AlreadyCovered { .. } => {
                Ok(true)
            }
            BatchApplyOutcome::GapRejected { .. }
            | BatchApplyOutcome::StaleGeneration { .. }
            | BatchApplyOutcome::StaleEpoch => Ok(false),
        }
    }
}

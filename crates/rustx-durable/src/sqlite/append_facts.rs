//! Typed values retained only for the native append that encoded them.
//! Reuse is authorized by exact bytes read from the current transaction; a
//! changed cell goes through its ordinary decoder, never an earlier read cut.
pub struct Captured<T> {
    pub bytes: Vec<u8>,
    pub value: T,
}
impl<T: Clone> Captured<T> {
    pub fn reuse(&self, stored: &[u8]) -> Option<T> {
        (self.bytes == stored).then(|| self.value.clone())
    }
}

pub struct Facts {
    pub witness: Option<super::observation_event::Captured>,
    pub execution: Option<super::observation_execution::Captured>,
    /// A following member event may reuse this value after checking its stored head.
    pub members: Option<super::observation_members::Captured>,
}

/// Only the pre-insert builder supplies this context. No persisted row exists
/// yet: fields refer to the same immutable event and independently prepared
/// domains in the enclosing savepoint, never to a cached historical read.
pub struct PendingEvent<'a> {
    pub execution: Option<&'a super::observation_execution::Captured>,
    pub transcript_cursor: Option<crate::TranscriptCursor>,
    pub message: Option<&'a super::canonical::ledger::PendingMessage<'a>>,
    pub trace_total: u64,
}

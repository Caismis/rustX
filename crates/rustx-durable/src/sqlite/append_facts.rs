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
    /// Original raw output and stream settlement preceded this row's Trace capture.
    pub canonical_publication_prepared: bool,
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
    pub assistant_ledger: Option<u64>,
    pub trace_total: u64,
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static LIFECYCLE_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
#[cfg(any(test, feature = "test-hooks"))]
pub fn lifecycle_probe() {
    LIFECYCLE_PROBES.with(|count| count.set(count.get() + 1));
}
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_lifecycle_probes() -> usize {
    LIFECYCLE_PROBES.with(|count| count.replace(0))
}

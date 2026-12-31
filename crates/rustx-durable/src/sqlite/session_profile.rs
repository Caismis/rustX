use rusqlite::trace::{TraceEvent, TraceEventCodes};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static OPEN: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
static WRITERS: AtomicU64 = AtomicU64::new(0);
static PENDING: AtomicU64 = AtomicU64::new(0);
static PENDING_PEAK: AtomicU64 = AtomicU64::new(0);
static STATEMENTS: AtomicU64 = AtomicU64::new(0);
pub(super) static BUSY: AtomicU64 = AtomicU64::new(0);
pub(super) static FROZEN_INPUTS: AtomicU64 = AtomicU64::new(0);
pub(super) static RECONSTRUCTIONS: AtomicU64 = AtomicU64::new(0);
pub(super) static ORIGINALS: AtomicU64 = AtomicU64::new(0);
pub(super) static PARENT_READS: AtomicU64 = AtomicU64::new(0);
pub(super) static LINEAGE_MESSAGES: AtomicU64 = AtomicU64::new(0);

pub(super) fn writer_started() {
    WRITERS.fetch_add(1, Relaxed);
}

pub(super) struct PendingWrite;

impl PendingWrite {
    pub(super) fn begin() -> Self {
        PENDING_PEAK.fetch_max(PENDING.fetch_add(1, Relaxed) + 1, Relaxed);
        Self
    }
}

impl Drop for PendingWrite {
    fn drop(&mut self) {
        PENDING.fetch_sub(1, Relaxed);
    }
}

pub(super) fn observe(connection: &rusqlite::Connection) {
    if std::env::var_os("RUSTX_RETENTION_PROFILE").is_none() {
        return;
    }
    PEAK.fetch_max(OPEN.fetch_add(1, Relaxed) + 1, Relaxed);
    connection.trace_v2(
        TraceEventCodes::SQLITE_TRACE_PROFILE | TraceEventCodes::SQLITE_TRACE_CLOSE,
        Some(|event| match event {
            TraceEvent::Profile(..) => {
                STATEMENTS.fetch_add(1, Relaxed);
            }
            TraceEvent::Close(_) => {
                OPEN.fetch_sub(1, Relaxed);
            }
            _ => {}
        }),
    );
}

#[must_use]
pub fn sample() -> serde_json::Value {
    serde_json::json!({
        "open_attempts": super::conversation_store_open_count(),
        "open": OPEN.load(Relaxed),
        "peak": PEAK.load(Relaxed),
        "writers_started": WRITERS.load(Relaxed),
        "concurrent_writes_peak": PENDING_PEAK.load(Relaxed),
        "statements": STATEMENTS.load(Relaxed),
        "busy_callbacks": BUSY.load(Relaxed),
        "frozen_inputs": FROZEN_INPUTS.load(Relaxed),
        "reconstructions": RECONSTRUCTIONS.load(Relaxed),
        "reconstructed_originals": ORIGINALS.load(Relaxed),
        "parent_reads": PARENT_READS.load(Relaxed),
        "lineage_messages": LINEAGE_MESSAGES.load(Relaxed),
    })
}

//! Bounded hints for one Client-owned, non-recursive workspace observer.
use crate::{DecimalU64, ReadError};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Maximum admitted native observers in one authenticated binding.
pub const MAX_WATCHES: usize = 32;
/// Maximum number of paths retained for one coalesced watch update.
pub const MAX_WATCH_HINT_PATHS: usize = 16;
/// Budget of the escaped path representation in one update.
pub const MAX_WATCH_HINT_BYTES: usize = 16 * 1024;
/// Maximum watched path specs synced for one Session configuration watch.
pub const MAX_CONFIG_WATCH_SPECS: usize = 256;
/// Maximum number of changed paths retained in one coalesced configuration batch.
pub const MAX_CONFIG_WATCH_PATHS: usize = 64;
/// Budget of the escaped path representation in one configuration watch batch.
pub const MAX_CONFIG_WATCH_BYTES: usize = 16 * 1024;
/// Maximum ready configuration-watch contexts reported on one control poll.
pub const MAX_READY_CONFIG_WATCHES: usize = 256;

/// Server-created incarnation, fixed at watch admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WatchId(DecimalU64);

impl WatchId {
    /// Allocate an identifier for a public file observer.
    #[must_use]
    pub fn file() -> Option<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .ok()
            .map(|id| Self(DecimalU64::new(id)))
    }

    /// Mint from a fresh nonzero Server counter.
    #[must_use]
    pub fn new(value: std::num::NonZeroU64) -> Self {
        Self(DecimalU64::new(value.get()))
    }
}

/// Data-lane registration and polling for authenticated Client watches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum WatchRequest {
    /// Observes an exact retained source under the bound Workspace.
    Register {
        /// Fresh watch identity for the caller.
        id: WatchId,
        /// Workspace-relative file or directory. Empty names the Workspace.
        path: PathBuf,
    },
    /// Collects the currently coalesced update for the watcher.
    Poll {
        /// The exact source registration identity.
        id: WatchId,
    },
}

/// Verified watcher receipt or one bounded delta.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum WatchReply {
    /// The Client registered the exact descriptor.
    Registered {
        /// The registered identity.
        id: WatchId,
    },
    /// Coalesced changes since the last poll.
    Changed(WatchChange),
    /// Coverage is lost while the exact watcher still owns native cleanup.
    Retiring {
        /// Identifies the request.
        id: WatchId,
    },
    /// Genuine admission or lookup refusal.
    Refused {
        /// Identifies the request.
        id: WatchId,
        /// Stable physical error code.
        kind: ReadError,
    },
    /// Native cleanup could not be confirmed.
    Unknown {
        /// Identifies the request.
        id: WatchId,
    },
}

/// One coalesced watch notice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchChange {
    /// Exact registered incarnation.
    pub id: WatchId,
    /// Workspace-relative paths under the exact watched source.
    pub changed_paths: Vec<PathBuf>,
    /// The consumer must re-read to establish current state.
    pub resync_required: bool,
    /// Physical observer cleanup completed and no later hints can follow.
    pub retired: bool,
}

/// One workspace-relative path and recursion mode for event-driven configuration watches.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigWatchSpec {
    /// Workspace-relative file or directory. Empty names the Workspace.
    pub path: PathBuf,
    /// Whether descendants under a directory are also observed.
    pub recursive: bool,
}

/// Data-lane synchronization and draining for event-driven configuration watches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum ConfigWatchRequest {
    /// Idempotently reconcile the Session's watched configuration paths.
    /// An empty list unsubscribes and releases all registrations.
    Sync {
        /// Desired workspace-relative watch specifications.
        watches: Vec<ConfigWatchSpec>,
    },
    /// Atomically drain pending changes and rearm future control-lane wakeups.
    Drain,
}

/// Bounded coalesced configuration watch changes for one Session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigWatchBatch {
    /// Workspace-relative paths affected since the previous drain.
    pub changed_paths: Vec<PathBuf>,
    /// True when overflow, rescan, or backend failure requires a full re-read.
    pub resync_required: bool,
    /// True when native watch coverage was lost and must be repaired via `Sync`.
    pub coverage_lost: bool,
}

/// Verified configuration watch receipt or drained change batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum ConfigWatchReply {
    /// The watch set reconciled; `complete` is true when all paths have native coverage.
    Synced {
        /// Whether every requested watch path achieved native coverage.
        complete: bool,
    },
    /// Atomically drained pending batch.
    Drained(ConfigWatchBatch),
    /// Genuine validation or authorization refusal.
    Refused {
        /// Stable physical error code.
        kind: ReadError,
    },
}

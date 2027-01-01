//! Backend-independent types for bounded canonical history reads and physical scans.

use std::collections::{BTreeMap, BTreeSet};

use rustx_identity::{CheckpointId, ConversationId, MessageId, ToolId};
use rustx_transcript::message::types::{ContentBlockIndex, MessageBlock};

/// One root-to-leaf segment in a captured conversation lineage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineageSegment {
    pub conversation_id: ConversationId,
    /// Inclusive upper bound on `entries.id` visible from this physical conversation.
    /// Enforces recursive `min` across all ancestor cutoffs (and `0` if empty/zero-retained).
    pub entry_through: u64,
    pub is_local: bool,
}

/// Exact classification of retired canonical originals through the checkpoint base frontier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetiredPartition {
    /// Compaction checkpoint exists, but zero canonical originals are retired.
    Empty,
    /// Proven continuous retired prefix: a canonical original in scope is retired iff
    /// `message_ordinal < retired_before_ordinal` (and `retired_before_ordinal > 1`).
    ContinuousPrefix { retired_before_ordinal: u64 },
    /// Non-contiguous retention: a canonical original with `message_ordinal <= base_frontier`
    /// is retired iff `!active_through_base.contains(&message_ordinal)`.
    NonContiguous {
        base_frontier: u64,
        active_through_base: BTreeSet<u64>,
    },
}

/// Compaction retirement state captured in one consistent read snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactionRetirement {
    NoCompaction,
    Compacted {
        checkpoint_id: CheckpointId,
        base_frontier: u64,
        /// Last retired canonical entry per physical conversation, excluding active tails.
        retired_entry_ends: BTreeMap<ConversationId, u64>,
        retired_partition: RetiredPartition,
    },
}

/// Fixed canonical history cut captured in one read transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationHistoryScope {
    pub conversation_id: ConversationId,
    pub checkpoint_id: Option<CheckpointId>,
    /// Fixed max `entries.id` visible in this cut (0 when empty).
    pub readable_end_entry: u64,
    /// Fixed max `message_ordinal` visible in this cut (0 when empty).
    pub readable_end_ordinal: u64,
    /// Root-to-leaf lineage segments, each clipped by recursive `min` ancestor cutoff.
    /// The local conversation is last, bounded by its own physical entry frontier at capture time.
    pub segments: Vec<LineageSegment>,
    pub retirement: CompactionRetirement,
}

impl ConversationHistoryScope {
    #[must_use]
    pub fn is_compacted(&self) -> bool {
        matches!(self.retirement, CompactionRetirement::Compacted { .. })
    }

    #[must_use]
    pub fn retired_before_ordinal(&self) -> Option<u64> {
        match &self.retirement {
            CompactionRetirement::Compacted {
                retired_partition:
                    RetiredPartition::ContinuousPrefix {
                        retired_before_ordinal,
                    },
                ..
            } => Some(*retired_before_ordinal),
            CompactionRetirement::NoCompaction
            | CompactionRetirement::Compacted {
                retired_partition: RetiredPartition::Empty | RetiredPartition::NonContiguous { .. },
                ..
            } => None,
        }
    }

    #[must_use]
    pub fn clip_readable_end_ordinal(&self, max_ordinal: u64) -> Self {
        let mut clipped = self.clone();
        clipped.readable_end_ordinal = clipped.readable_end_ordinal.min(max_ordinal);
        clipped
    }

    #[must_use]
    pub fn has_retired_messages(&self) -> bool {
        match &self.retirement {
            CompactionRetirement::NoCompaction => false,
            CompactionRetirement::Compacted {
                retired_partition, ..
            } => retired_partition
                .newest_first(self.readable_end_ordinal)
                .next()
                .is_some(),
        }
    }

    #[must_use]
    pub fn is_ordinal_in_scope(&self, ordinal: u64) -> bool {
        ordinal >= 1 && ordinal <= self.readable_end_ordinal
    }

    #[must_use]
    pub fn is_ordinal_active(&self, ordinal: u64) -> bool {
        if !self.is_ordinal_in_scope(ordinal) {
            return false;
        }
        match &self.retirement {
            CompactionRetirement::NoCompaction
            | CompactionRetirement::Compacted {
                retired_partition: RetiredPartition::Empty,
                ..
            } => true,
            CompactionRetirement::Compacted {
                retired_partition:
                    RetiredPartition::ContinuousPrefix {
                        retired_before_ordinal,
                    },
                ..
            } => ordinal >= *retired_before_ordinal,
            CompactionRetirement::Compacted {
                retired_partition:
                    RetiredPartition::NonContiguous {
                        base_frontier,
                        active_through_base,
                    },
                ..
            } => ordinal > *base_frontier || active_through_base.contains(&ordinal),
        }
    }

    #[must_use]
    pub fn is_ordinal_retired(&self, ordinal: u64) -> bool {
        self.is_ordinal_in_scope(ordinal) && !self.is_ordinal_active(ordinal)
    }

    #[must_use]
    pub fn active_through_base_ordinals(&self) -> Option<&BTreeSet<u64>> {
        match &self.retirement {
            CompactionRetirement::Compacted {
                retired_partition:
                    RetiredPartition::NonContiguous {
                        active_through_base,
                        ..
                    },
                ..
            } => Some(active_through_base),
            CompactionRetirement::NoCompaction
            | CompactionRetirement::Compacted {
                retired_partition:
                    RetiredPartition::Empty | RetiredPartition::ContinuousPrefix { .. },
                ..
            } => None,
        }
    }
}

impl RetiredPartition {
    pub(crate) fn from_originals(base_frontier: u64, active: BTreeSet<u64>, last: u64) -> Self {
        if last == 0 {
            Self::Empty
        } else if active.first().is_none_or(|&first| first > last) {
            Self::ContinuousPrefix {
                retired_before_ordinal: last + 1,
            }
        } else {
            Self::NonContiguous {
                base_frontier,
                active_through_base: active,
            }
        }
    }

    pub(crate) fn newest_first(&self, through: u64) -> impl Iterator<Item = u64> + '_ {
        let (end, active) = match self {
            Self::Empty => (0, None),
            Self::ContinuousPrefix {
                retired_before_ordinal,
            } => (retired_before_ordinal.saturating_sub(1), None),
            Self::NonContiguous {
                base_frontier,
                active_through_base,
            } => (*base_frontier, Some(active_through_base)),
        };
        (1..=end.min(through))
            .rev()
            .filter(move |n| active.is_none_or(|set| !set.contains(n)))
    }
}

/// One canonically decoded message returned by a bounded history read.
#[derive(Debug, Clone, PartialEq)]
pub struct CanonicalHistoryRecord {
    pub source_conversation_id: ConversationId,
    pub entry_id: u64,
    pub message_ordinal: u64,
    pub message_id: MessageId,
    pub committed_at_ms: i64,
    pub message: MessageBlock,
    pub active: bool,
}

/// One ascending page from a bounded canonical history range read.
#[derive(Debug, Clone, PartialEq)]
pub struct CanonicalHistoryPage {
    pub records: Vec<CanonicalHistoryRecord>,
    pub next_after_ordinal: Option<u64>,
    pub has_more: bool,
}

/// Distinguishes uncompacted history from an empty retired set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetiredTailStatus {
    NoCompaction,
    EmptyRetiredSet,
    Available,
}

/// Ascending tail page of eligible retired canonical originals.
#[derive(Debug, Clone, PartialEq)]
pub struct CanonicalHistoryTailPage {
    pub status: RetiredTailStatus,
    pub records: Vec<CanonicalHistoryRecord>,
}

/// One physically owned canonical message row for derived indexing.
#[derive(Debug, Clone, PartialEq)]
pub struct PhysicalMessageRecord {
    pub source_conversation_id: ConversationId,
    pub entry_id: u64,
    pub message_ordinal: u64,
    pub message_id: MessageId,
    pub committed_at_ms: i64,
    pub message: MessageBlock,
    /// For Code Mode (`CODE_MODE_TOOL_ID`) calls/results, distinct child `ToolId`s recorded
    /// in `native_tool_invocation` programmatic journal events for `(assistant_message_id, block_index)`.
    pub programmatic_child_tool_ids: BTreeMap<ContentBlockIndex, Vec<ToolId>>,
}

/// A secondary index can consume complete committed entries without reopening the store.
/// The receiver only enqueues. A gap asks it to resume from its own durable cursor.
pub trait MessageObserver: Send + Sync {
    fn committed(&self, messages: Vec<PhysicalMessageRecord>, root: bool);
    fn gap(&self, through: u64, ordinal: u64);
}

/// One bounded physical entry scan page covering physically owned rows only.
#[derive(Debug, Clone, PartialEq)]
pub struct PhysicalMessageScanPage {
    pub conversation_id: ConversationId,
    pub after_entry_id: u64,
    pub examined_through: u64,
    pub physical_frontier: u64,
    /// True when `after_entry_id > physical_frontier` (e.g., store rewound / lost tail).
    pub rewound: bool,
    pub records: Vec<PhysicalMessageRecord>,
    /// Number of physical `main.entries` rows examined (including journal-only rows).
    pub entries_examined: usize,
    /// Total JSON payload bytes decoded across `records`.
    pub bytes_scanned: usize,
    /// True when scanning stopped early because adding the next message would exceed `max_bytes`.
    pub truncated_by_bytes: bool,
    pub has_more: bool,
}

/// Physical lineage metadata for one conversation row in a Session database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhysicalConversationLineage {
    pub conversation_id: ConversationId,
    pub parent_conversation_id: Option<ConversationId>,
    pub parent_through_entry: Option<u64>,
    pub retired: bool,
    pub physical_entry_frontier: u64,
}

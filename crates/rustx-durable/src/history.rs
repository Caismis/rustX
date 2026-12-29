//! Backend-independent types for bounded canonical history reads and physical scans.

use std::collections::{BTreeMap, BTreeSet};

use rustx_types::message::types::{ContentBlockIndex, MessageBlock};
use rustx_types::runtime::identity::{CheckpointId, ConversationId, MessageId, ToolId};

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
        /// Active original `MessageId`s explicitly referenced as `CheckpointMessage::Original`
        /// in the head checkpoint.
        checkpoint_original_ids: BTreeSet<MessageId>,
        /// Last retired canonical entry per physical conversation, excluding active tails.
        retired_entry_ends: BTreeMap<ConversationId, u64>,
        /// Ordinals of those checkpoint originals (`<= base_frontier`).
        checkpoint_original_ordinals: BTreeSet<u64>,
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
        if self.readable_end_ordinal == 0 {
            return false;
        }
        match &self.retirement {
            CompactionRetirement::NoCompaction
            | CompactionRetirement::Compacted {
                retired_partition: RetiredPartition::Empty,
                ..
            } => false,
            CompactionRetirement::Compacted {
                retired_partition:
                    RetiredPartition::ContinuousPrefix {
                        retired_before_ordinal,
                    },
                ..
            } => *retired_before_ordinal > 1,
            CompactionRetirement::Compacted {
                retired_partition:
                    RetiredPartition::NonContiguous {
                        base_frontier,
                        active_through_base,
                    },
                ..
            } => {
                let hi = (*base_frontier).min(self.readable_end_ordinal);
                if hi == 0 {
                    return false;
                }
                for (expected, &active) in (1_u64..=hi).zip(active_through_base.range(1..=hi)) {
                    if active != expected {
                        return true;
                    }
                    if expected == hi {
                        return false;
                    }
                }
                true
            }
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

/// Classifies retired canonical originals through `base_frontier` from `(ordinal, active)` pairs.
///
/// The input must contain every canonical row in the clipped lineage with
/// `message_ordinal <= base_frontier` in ascending ordinal order.
#[must_use]
pub fn classify_retired_partition(
    base_frontier: u64,
    rows: impl IntoIterator<Item = (u64, bool)>,
) -> RetiredPartition {
    let mut max_retired: Option<u64> = None;
    let mut min_active: Option<u64> = None;
    let mut active_through_base = BTreeSet::new();
    for (ordinal, active) in rows {
        if active {
            min_active = Some(min_active.map_or(ordinal, |current| current.min(ordinal)));
            active_through_base.insert(ordinal);
        } else {
            max_retired = Some(max_retired.map_or(ordinal, |current| current.max(ordinal)));
        }
    }
    let Some(max_retired) = max_retired else {
        return RetiredPartition::Empty;
    };
    if min_active.is_none_or(|min_active| max_retired < min_active) {
        RetiredPartition::ContinuousPrefix {
            retired_before_ordinal: max_retired.saturating_add(1),
        }
    } else {
        RetiredPartition::NonContiguous {
            base_frontier,
            active_through_base,
        }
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

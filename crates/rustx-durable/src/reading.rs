//! Bounded reading projections over existing native Attempt and transcript owners.
use rustx_types::runtime::identity::{AttemptId, ConversationId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const TURN_PAGE_MAX: usize = 64;
/// One rail-card line of the turn's opening human message or Agent task.
pub const TURN_PROMPT_PREVIEW_MAX: usize = 50;
/// Three rail-card lines of the turn's final response.
pub const TURN_RESPONSE_PREVIEW_MAX: usize = 120;

/// Origin survives lineage copying; ordinal never participates in identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConversationTurnId {
    pub conversation_id: ConversationId,
    pub attempt_id: AttemptId,
}

/// An immutable read ends at the final entry of the published transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntryReadCut {
    pub conversation_id: ConversationId,
    pub through: u64,
}

/// Native bounds resolved within a read transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConversationReadCut {
    pub conversation_id: ConversationId,
    pub through: u64,
    pub journal: u64,
    pub transcript: u64,
    /// Advances on every edit/removal/adoption of a mutable pending transcript body.
    pub mutation_revision: u64,
    /// Immutable canonical Ledger frontier at this same native transaction cut.
    pub ledger_through: u64,
    /// Native model-context structure revision, separate from canonical history.
    pub surface_revision: rustx_conversation::SurfaceRevision,
    /// Actual retained transcript count, distinct from its positional frontier.
    pub transcript_total: u64,
    /// Native acceptance frontier, including pending Context without transcript positions.
    pub pending_through: u64,
    /// Exact pending count at this cut, separate from transcript collection size.
    pub pending_total: u64,
}

impl ConversationReadCut {
    #[must_use]
    pub fn entry_cut(&self) -> EntryReadCut {
        EntryReadCut {
            conversation_id: self.conversation_id.clone(),
            through: self.through,
        }
    }

    /// Append-only growth preserves a cut; foreign, future or mutated cuts fail.
    #[must_use]
    pub fn reconstructible_from(&self, current: &Self) -> bool {
        self.conversation_id == current.conversation_id
            && self.through <= current.through
            && self.journal <= current.journal
            && self.transcript <= current.transcript
            && self.ledger_through <= current.ledger_through
            && self.surface_revision <= current.surface_revision
            && self.transcript_total <= current.transcript_total
            && self.pending_through <= current.pending_through
            && self.mutation_revision == current.mutation_revision
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConversationTurn {
    pub id: ConversationTurnId,
    pub ordinal: usize,
    /// None until native work has a visible member or terminal position.
    pub cursor: Option<super::TranscriptCursor>,
    /// The turn's opening human message or Agent task; empty when none was adopted.
    #[schemars(length(max = 50))]
    pub prompt: String,
    /// The turn's final text-bearing response; empty until the turn settles.
    #[schemars(length(max = 120))]
    pub response: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConversationTurnPage {
    pub cut: ConversationReadCut,
    pub total: usize,
    pub offset: usize,
    #[schemars(length(max = 64))]
    pub turns: Vec<ConversationTurn>,
}

/// Bounded windows positioned by native Turn identity or by a captured read cut.
/// Append-only live growth preserves a cut; mutation invalidates it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ConversationWindowAt {
    Latest,
    Older {
        before: super::TranscriptCursor,
        cut: Option<ConversationReadCut>,
    },
    Newer {
        after: super::TranscriptCursor,
        cut: ConversationReadCut,
    },
    Turn {
        id: ConversationTurnId,
        cut: ConversationReadCut,
    },
    /// Original source-advertised outline order under this exact native cut.
    TurnOrdinal {
        #[schemars(range(min = 1, max = 9_007_199_254_740_991_u64))]
        ordinal: u64,
        cut: ConversationReadCut,
    },
    /// Finite immutable canonical locator; absent cut captures native facts.
    Canonical {
        locator: rustx_types::observation::content::CanonicalContentLocator,
        cut: Option<ConversationReadCut>,
    },
    /// Exact canonical message position; absent cut captures current native facts.
    Message {
        id: rustx_types::runtime::identity::MessageId,
        cut: Option<ConversationReadCut>,
    },
}

#[derive(Debug)]
pub struct DurableConversationWindow {
    pub cut: ConversationReadCut,
    pub page: super::TranscriptPage,
    pub newer_cursor: Option<super::TranscriptCursor>,
    pub target: Option<ConversationTurnId>,
    pub target_cursor: Option<super::TranscriptCursor>,
}

/// Immutable reading provenance in native start order, separate from finalized responses.
/// Members and predecessor use destination identities after lineage remapping.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnReadingProvenance {
    pub id: ConversationTurnId,
    pub process_message_ids: Vec<rustx_types::runtime::identity::MessageId>,
    /// Canonical predecessor of a terminal-only location; None precedes all content.
    pub preceding_message_id: Option<rustx_types::runtime::identity::MessageId>,
    /// The canonical human message or Agent task that opened the turn, when retained.
    pub prompt_message_id: Option<rustx_types::runtime::identity::MessageId>,
    pub outcome: InheritedTurnOutcome,
    pub started_at: Option<chrono::DateTime<chrono::Utc>>,
    pub ended_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The origin Attempt's execution totals at the lineage cut. A seed written
    /// before this evidence existed has none, and contributes no totals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<TurnExecution>,
}

/// Additive execution evidence of one native Attempt through a lineage cut.
///
/// As a `DeepSeek` Harness fork folds its copied event prefix, a lineage child's
/// whole-conversation statistics and context occupancy include the turns it
/// inherited. These are the Attempt's own facts, never destination execution:
/// they own no request, Tool, settlement or live clock.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnExecution {
    /// Logical model steps (`TurnStarted`).
    pub steps: u64,
    pub model_requests: u64,
    pub requests_with_usage: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reported_usage: Option<rustx_types::model::types::ModelUsage>,
    /// Whether the Attempt closed with a finalized response.
    pub completed_response: bool,
    /// Summed request generation work, as `ActivityFold` measures it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_ms: Option<u64>,
    pub ttft_ms: u64,
    pub ttft_requests: u64,
    pub decode_ms: u64,
    pub decode_tokens: u64,
    /// Summed settled foreground Tool time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_ms: Option<u64>,
    /// The context reading after the Attempt's last request, absent when that
    /// request reported none or a later compaction invalidated it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub occupancy: Option<rustx_types::context::occupancy::ContextOccupancy>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TurnProcessOutcome {
    Running,
    IncompleteAtCut,
    Completed,
    Cancelled,
    Failed,
    TimedOut,
    LimitExceeded,
}

/// Immutable inherited reading meaning; source execution can never remain live here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InheritedTurnOutcome {
    IncompleteAtCut,
    Completed,
    Cancelled,
    Failed,
    TimedOut,
    LimitExceeded,
}

impl From<InheritedTurnOutcome> for TurnProcessOutcome {
    fn from(outcome: InheritedTurnOutcome) -> Self {
        match outcome {
            InheritedTurnOutcome::IncompleteAtCut => Self::IncompleteAtCut,
            InheritedTurnOutcome::Completed => Self::Completed,
            InheritedTurnOutcome::Cancelled => Self::Cancelled,
            InheritedTurnOutcome::Failed => Self::Failed,
            InheritedTurnOutcome::TimedOut => Self::TimedOut,
            InheritedTurnOutcome::LimitExceeded => Self::LimitExceeded,
        }
    }
}

/// One durable lineage authority (R, C). `surface_revision` R selects structure;
/// invocation-time `read_cut` C selects temporal execution-derived facts, acquired
/// by the first read in one backend snapshot transaction. The same R at a newer C
/// may retain a newer outcome; later source activity cannot change captured (R, C).
#[derive(Debug, Clone, PartialEq)]
pub struct LineageReadCut {
    /// Canonical ranges that were placed together by one adoption entry.
    pub adopted_batches: Vec<std::ops::RangeInclusive<usize>>,
    /// Source-owned Journal bound captured with the selected structural prefix.
    pub source_journal_through: u64,
    pub raw_tool_arguments: Vec<super::CanonicalRawToolArguments>,
    /// Archived child publications keyed by their one-based canonical report ordinal.
    pub child_reports: ChildReports,
    pub code_mode_history: crate::CodeModeStoreHistory,
    pub projections: Vec<crate::projection::ProjectionCheckpoint>,
    pub read_cut: ConversationReadCut,
    pub conversation_id: ConversationId,
    pub surface_revision: rustx_conversation::SurfaceRevision,
    pub messages: Vec<rustx_types::message::types::MessageBlock>,
    pub canonical: Vec<rustx_types::message::types::MessageBlock>,
    pub surface_history: Vec<rustx_conversation::SurfaceOp>,
    pub completed_responses: Vec<super::response::CompletedResponseProvenance>,
    pub turns: Vec<TurnReadingProvenance>,
}

/// Full child reports attached to their canonical publication ordinals.
pub type ChildReports =
    std::collections::BTreeMap<usize, rustx_types::runtime::subagent::ChildReport>;

impl LineageReadCut {
    /// Round an interior prefix down to the last complete adoption boundary.
    #[must_use]
    pub fn whole_prefix(&self, through: usize) -> usize {
        whole_adoption_prefix(&self.adopted_batches, through)
    }
}

pub(crate) fn whole_adoption_prefix(
    batches: &[std::ops::RangeInclusive<usize>],
    through: usize,
) -> usize {
    let index = batches.partition_point(|batch| *batch.end() <= through);
    batches
        .get(index)
        .filter(|batch| batch.contains(&through))
        .map_or(through, |batch| batch.start() - 1)
}

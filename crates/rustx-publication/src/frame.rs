//! The typed publication vocabulary.
//!
//! The vocabulary is deliberately lossless enough to reconstruct exactly what
//! rustX committed for release, and no more: it is a release record, never a
//! second canonical message representation and never a Tool Plane execution
//! record.

use serde::{Deserialize, Serialize};

use rustx_types::message::types::ContentBlockIndex;
use rustx_types::runtime::identity::{
    AttemptId, MessageId, PublicationStreamId, RequestId, ToolCallId, TurnId,
};
use rustx_types::tools::types::{ToolCall, ToolCallStart};

/// Finite observation evidence produced inside the existing frame staging transaction.
/// Returning this receipt never grants access beyond its exact committed frame.
#[derive(Debug, Clone, PartialEq)]
pub struct PublicationFrameReceipt {
    /// Native P committed, but its optional bounded display layout is unavailable.
    pub unavailable: bool,
    pub stream_id: PublicationStreamId,
    pub sequence: u64,
    pub content: Vec<rustx_types::observation::content::ContentRef>,
    pub suffix_bytes: Option<u64>,
    pub block_ordinal: Option<u64>,
    pub block_total: u64,
    pub tool_ordinal: Option<u64>,
    pub tool_total: u64,
}

/// One committed-for-release payload of a publication stream.
///
/// Every suffix variant carries the **increment** rustX committed, not the
/// accumulated block: the accumulated form is recovered by folding a stream's
/// frames in sequence order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PublicationPayload {
    /// A committed-for-release suffix of one text output block.
    TextSuffix {
        /// The output block the suffix extends.
        block_index: ContentBlockIndex,
        /// The committed suffix.
        suffix: String,
    },
    /// A committed-for-release suffix of one reasoning output block.
    ReasoningSuffix {
        /// The output block the suffix extends.
        block_index: ContentBlockIndex,
        /// The committed suffix.
        suffix: String,
    },
    /// A committed-for-release suffix of one refusal output block. Refusal is
    /// preserved as refusal and never flattened into text.
    RefusalSuffix {
        /// The output block the suffix extends.
        block_index: ContentBlockIndex,
        /// The committed suffix.
        suffix: String,
    },
    /// A model **proposal** to call a tool started.
    ///
    /// This is not a Tool Plane fact: nothing was authorized, invoked, or
    /// executed by the appearance of this frame.
    ProposedToolCallStarted {
        /// The output block carrying the proposal.
        block_index: ContentBlockIndex,
        /// The proposal identity and metadata known at start.
        call: ToolCallStart,
    },
    /// A committed-for-release suffix of one tool-call proposal's raw
    /// argument text.
    ProposedToolCallArgumentsSuffix {
        /// The output block carrying the proposal.
        block_index: ContentBlockIndex,
        /// The proposal being assembled.
        call_id: ToolCallId,
        /// The committed raw argument suffix.
        suffix: String,
    },
    /// A model tool-call **proposal** finished assembling.
    ///
    /// A completed proposal is still only a proposal. Whether it was ever
    /// authorized or executed is a Tool Plane fact recorded in the Event
    /// Journal, never in this plane.
    ProposedToolCallCompleted {
        /// The output block carrying the proposal.
        block_index: ContentBlockIndex,
        /// The fully assembled proposal.
        call: ToolCall,
    },
    /// Provider completion was structurally accepted with no buffered visible
    /// payload remaining.
    ///
    /// The frame exists so the publication terminal transition always has a
    /// frame to commit atomically with its marker, without delaying any
    /// visible text that does not exist.
    TerminalOnly,
}

impl PublicationPayload {
    /// The committed byte weight of this payload, used by the bounded
    /// coalescing policy. Tool identities and completed arguments also count;
    /// oversized argument encoding stops at the default pressure budget.
    #[must_use]
    pub fn byte_weight(&self) -> usize {
        match self {
            Self::TextSuffix { suffix, .. }
            | Self::ReasoningSuffix { suffix, .. }
            | Self::RefusalSuffix { suffix, .. } => suffix.len(),
            Self::ProposedToolCallArgumentsSuffix {
                suffix, call_id, ..
            } => suffix.len().saturating_add(call_id.as_str().len()),
            Self::ProposedToolCallStarted { call, .. } => call
                .id
                .as_str()
                .len()
                .saturating_add(call.tool_id.as_str().len())
                .saturating_add(call.name.len()),
            Self::ProposedToolCallCompleted { call, .. } => call
                .id
                .as_str()
                .len()
                .saturating_add(call.tool_id.as_str().len())
                .saturating_add(call.name.len())
                .saturating_add(argument_weight(&call.arguments)),
            Self::TerminalOnly => 0,
        }
    }

    /// Whether this payload is a structural boundary that must not be
    /// coalesced across: a proposal start or completion is released as its
    /// own observable transition.
    #[must_use]
    pub const fn is_structural_boundary(&self) -> bool {
        matches!(
            self,
            Self::ProposedToolCallStarted { .. } | Self::ProposedToolCallCompleted { .. }
        )
    }

    /// Merges `other` into this payload when both are adjacent suffixes of
    /// the same target, returning `other` unchanged when they cannot merge.
    ///
    /// Coalescing is only ever suffix concatenation on one identical target,
    /// so a merged frame carries exactly the bytes the provider produced, in
    /// the order it produced them.
    pub fn merge(&mut self, other: Self) -> Option<Self> {
        match (self, other) {
            (
                Self::TextSuffix {
                    block_index,
                    suffix,
                },
                Self::TextSuffix {
                    block_index: other_index,
                    suffix: other_suffix,
                },
            )
            | (
                Self::ReasoningSuffix {
                    block_index,
                    suffix,
                },
                Self::ReasoningSuffix {
                    block_index: other_index,
                    suffix: other_suffix,
                },
            )
            | (
                Self::RefusalSuffix {
                    block_index,
                    suffix,
                },
                Self::RefusalSuffix {
                    block_index: other_index,
                    suffix: other_suffix,
                },
            ) if *block_index == other_index => {
                suffix.push_str(&other_suffix);
                None
            }
            (
                Self::ProposedToolCallArgumentsSuffix {
                    block_index,
                    call_id,
                    suffix,
                },
                Self::ProposedToolCallArgumentsSuffix {
                    block_index: other_index,
                    call_id: other_call,
                    suffix: other_suffix,
                },
            ) if *block_index == other_index && *call_id == other_call => {
                suffix.push_str(&other_suffix);
                None
            }
            (_, other) => Some(other),
        }
    }
}

// Count without constructing a second encoded argument buffer. An over-budget
// value forces an immediate pressure flush; it is never truncated or discarded.
fn argument_weight(value: &serde_json::Value) -> usize {
    struct Length(usize);
    impl std::io::Write for Length {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_add(bytes.len())
                .filter(|size| *size <= super::coalescer::DEFAULT_PUBLICATION_MAX_BYTES)
                .ok_or_else(|| std::io::Error::other("publication pressure budget reached"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut length = Length(0);
    serde_json::to_writer(&mut length, value).map_or(usize::MAX, |()| length.0)
}

/// One durable publication frame: the unit rustX commits before release.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicationFrame {
    /// The publication stream this frame belongs to.
    pub stream_id: PublicationStreamId,
    /// The provisional canonical identity the stream publishes under.
    pub message_id: MessageId,
    /// The stream-local monotonic frame sequence, from zero.
    pub sequence: u64,
    /// The committed-for-release payload.
    pub payload: PublicationPayload,
}

/// The immutable identity of one opened publication stream.
///
/// Every field pins the stream to the exact request generation that started
/// it: an external resource, Skill, or Tool configuration edit during
/// streaming can never re-associate an in-flight stream with a newer
/// generation, and recovery classifies the stream from these frozen
/// identities alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicationStreamStart {
    /// The publication identity.
    pub stream_id: PublicationStreamId,
    /// The owning attempt.
    pub attempt_id: AttemptId,
    /// The owning turn.
    pub turn_id: TurnId,
    /// The exact provider request whose output this stream publishes.
    pub request_id: RequestId,
    /// The provisional canonical identity the stream publishes under.
    pub message_id: MessageId,
}

/// The one final settlement of a publication stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicationSettlement {
    /// Publication reached U and the Assistant reached C. The canonical
    /// Assistant is the long-term conversation authority.
    Canonical,
    /// The generation closed without a canonical Assistant.
    Discarded,
}

impl PublicationSettlement {
    /// The durable textual form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Canonical => "canonical",
            Self::Discarded => "discarded",
        }
    }

    /// Parses the durable textual form.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "canonical" => Some(Self::Canonical),
            "discarded" => Some(Self::Discarded),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicationStreamRecord {
    /// The frozen stream identity.
    pub start: PublicationStreamStart,
    /// The publication terminal marker: the sequence of the final frame of
    /// the U transaction, or `None` when U never committed.
    pub terminal_sequence: Option<u64>,
    /// The final settlement, or `None` while the stream is unsettled.
    pub settlement: Option<PublicationSettlement>,
}

impl PublicationStreamRecord {
    /// Whether U committed for this stream.
    #[must_use]
    pub const fn reached_publication_terminal(&self) -> bool {
        self.terminal_sequence.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::{PublicationPayload, PublicationSettlement};
    use rustx_types::message::types::ContentBlockIndex;
    /// Adjacent suffixes of the same target merge; a different target does
    /// not merge into the previous payload.
    #[test]
    fn suffix_merging_is_target_scoped() {
        let mut payload = PublicationPayload::TextSuffix {
            block_index: ContentBlockIndex::new(0),
            suffix: "he".to_owned(),
        };
        assert!(
            payload
                .merge(PublicationPayload::TextSuffix {
                    block_index: ContentBlockIndex::new(0),
                    suffix: "llo".to_owned(),
                })
                .is_none()
        );
        assert_eq!(
            payload,
            PublicationPayload::TextSuffix {
                block_index: ContentBlockIndex::new(0),
                suffix: "hello".to_owned(),
            }
        );
        let rejected = payload.merge(PublicationPayload::TextSuffix {
            block_index: ContentBlockIndex::new(1),
            suffix: "!".to_owned(),
        });
        assert!(rejected.is_some());
        let rejected = payload.merge(PublicationPayload::ReasoningSuffix {
            block_index: ContentBlockIndex::new(0),
            suffix: "?".to_owned(),
        });
        assert!(rejected.is_some());
    }

    /// The durable settlement form round-trips.
    #[test]
    fn settlement_round_trips_through_its_durable_form() {
        for settlement in [
            PublicationSettlement::Canonical,
            PublicationSettlement::Discarded,
        ] {
            assert_eq!(
                PublicationSettlement::parse(settlement.as_str()),
                Some(settlement)
            );
        }
        assert!(PublicationSettlement::parse("published").is_none());
    }
}

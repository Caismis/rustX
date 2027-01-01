//! A request owns a live output buffer. Its timer checkpoints unfinished
//! frames. On acceptance the assistant message owns the visible content.

pub const MAX_FRAME_BYTES: usize = 65_536;

use crate::{StoreError, TranscriptCommitReceipt};
use rustx_events::types::{ModelRetryRecovery, RuntimeEvent, RuntimeEventEnvelope};
use rustx_transcript::message::types::MessageBlock;
use serde::{Deserialize, Serialize};

use rustx_identity::{AttemptId, MessageId, PublicationStreamId, RequestId, ToolCallId, TurnId};
use rustx_transcript::message::types::ContentBlockIndex;
use rustx_transcript::tools::types::{ToolCall, ToolCallStart};

pub use crate::sqlite::{OutputBlock, OutputHead, ReleasedOutput};

/// One increment to a block in the live output buffer.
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

fn argument_weight(value: &serde_json::Value) -> usize {
    struct Length(usize);
    impl std::io::Write for Length {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_add(bytes.len())
                .filter(|size| *size <= MAX_FRAME_BYTES)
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

/// A sequenced increment of a live response.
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

#[derive(Debug, Clone, Copy)]
pub struct Backoff {
    pub number: u32,
    pub index: u32,
    pub maximum: u32,
    pub delay_ms: u64,
}

impl Backoff {
    #[must_use]
    pub fn next(
        previous: u32,
        used: u32,
        maximum: u32,
        provider_delay: Option<u64>,
        deferred: bool,
    ) -> Option<Self> {
        let index = used.checked_add(1)?;
        if matches!(
            rustx_kernel::model_interruption(index, maximum, deferred),
            rustx_kernel::ModelAction::Interrupt | rustx_kernel::ModelAction::CancelAndInterrupt
        ) {
            return None;
        }
        Some(Self {
            number: previous.checked_add(1)?,
            index,
            maximum,
            delay_ms: rustx_kernel::retry_delay(index, provider_delay),
        })
    }
}

#[derive(Clone, Copy)]
pub enum AfterFailure {
    Finish,
    Backoff(Backoff),
    Correct {
        number: u32,
        index: u32,
        maximum: u32,
    },
    Compact,
}

pub struct FailedRequest {
    pub(crate) compact: bool,
    pub failure: RuntimeEventEnvelope,
    pub retry: Option<RuntimeEventEnvelope>,
}

impl FailedRequest {
    #[must_use]
    pub fn new(failure: RuntimeEventEnvelope, next: AfterFailure) -> Self {
        let schedule = match next {
            AfterFailure::Finish | AfterFailure::Compact => None,
            AfterFailure::Backoff(plan) => Some((
                ModelRetryRecovery::TransientBackoff,
                plan.number,
                plan.index,
                plan.maximum,
                Some(plan.delay_ms),
            )),
            AfterFailure::Correct {
                number,
                index,
                maximum,
            } => Some((
                ModelRetryRecovery::CorrectiveGeneration,
                number,
                index,
                maximum,
                None,
            )),
        };
        let retry = schedule.map(
            |(recovery, retry_number, retry_index, retry_max, retry_delay_ms)| {
                let RuntimeEvent::ModelRequestFailed { request_id, .. } = &failure.event else {
                    unreachable!("retry belongs to a failed request");
                };
                RuntimeEventEnvelope {
                    event_id: rustx_identity::EventId::new(""),
                    sequence: 0,
                    conversation_id: failure.conversation_id.clone(),
                    attempt_id: failure.attempt_id.clone(),
                    turn_id: failure.turn_id.clone(),
                    timestamp: failure.timestamp,
                    tool_occurrence: None,
                    observation: None,
                    event: RuntimeEvent::ModelRetryScheduled {
                        failed_request_id: request_id.clone(),
                        retry_number,
                        retry_delay_ms,
                        recovery,
                        retry_index,
                        retry_max,
                    },
                }
            },
        );
        Self {
            failure,
            retry,
            compact: matches!(next, AfterFailure::Compact),
        }
    }
}

impl crate::Session {
    /// Settles a generation as an aborted Assistant. A live writer includes
    /// its held output, while recovery sees the last durable prefix.
    pub fn abort_publication(
        &self,
        start: &PublicationStreamStart,
        timestamp: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<AbortedPublication>, StoreError> {
        self.settle_interrupted_publication(Some(start), timestamp, None)
            .map(|(partial, _)| partial)
    }
}

pub struct AbortedPublication {
    pub message: MessageBlock,
    pub event: RuntimeEventEnvelope,
    pub receipt: TranscriptCommitReceipt,
}

#[cfg(test)]
mod tests {
    use super::PublicationPayload;
    use rustx_transcript::message::types::ContentBlockIndex;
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
}

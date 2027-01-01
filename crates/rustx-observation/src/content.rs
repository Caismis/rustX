//! Exact byte locators over the three existing conversation authorities.
//!
//! References are read evidence, never authorization. The attachment/Child
//! owner authorizes the target; the store verifies all byte identity evidence.
use rustx_identity::{
    AttemptId, ConversationId, MessageId, PublicationStreamId, RequestId, TurnId,
};
use rustx_transcript::message::types::ContentBlockIndex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const CONTENT_READ_MAX_BYTES: u32 = 65_536;
pub const CONTENT_SAFE_INTEGER_MAX: u64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ContentRepresentation {
    Utf8Text,
    RawJsonUtf8,
    BinaryBytes,
    /// Compact JSON, recursively sorted object keys, `serde_json` number/string
    /// encoding, no whitespace; array order is preserved. Never raw JSON.
    CanonicalJsonV1,
}
impl ContentRepresentation {
    /// Private storage/cache key; serde retains the descriptive public name.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Utf8Text => "t",
            Self::RawJsonUtf8 => "r",
            Self::BinaryBytes => "b",
            Self::CanonicalJsonV1 => "j",
        }
    }
}
/// Exact deterministic component of one immutable canonical message.
/// Metadata encodings omit content payload fields; loading them merges metadata
/// into the corresponding message/block without replacing already loaded bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CanonicalContentComponent {
    Payload,
    BlockMetadata,
    /// Anchored at block index zero even when the message has no content blocks.
    MessageMetadata,
    /// The ordered, nonempty Todo effect array of a Tool result, encoded as
    /// `CanonicalJsonV1` at index zero independently of model content blocks.
    TodoEffects,
}
impl CanonicalContentComponent {
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Payload => "canonical",
            Self::BlockMetadata => "cb",
            Self::MessageMetadata => "cm",
            Self::TodoEffects => "todo_effects",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PublicationContentComponent {
    Payload,
    BlockMetadata,
}
/// A message address or a committed Workflow manifest. Only delivery readers
/// may dereference the latter, under the owning Conversation's journal cut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum CanonicalContentLocator {
    ByWorkflowDelivery {
        #[schemars(range(min = 1, max = 9_007_199_254_740_991_u64))]
        sequence: u64,
    },
    ByMessageId {
        message_id: MessageId,
    },
    ByLedgerPosition {
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        position: u64,
    },
}
impl CanonicalContentLocator {
    #[must_use]
    pub fn key(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Self::ByWorkflowDelivery { sequence } => {
                std::borrow::Cow::Owned(format!("workflow.journal:{sequence}"))
            }
            Self::ByMessageId { message_id } => {
                std::borrow::Cow::Owned(format!("message:{}", message_id.as_str()))
            }
            Self::ByLedgerPosition { position } => {
                std::borrow::Cow::Owned(format!("ledger:{position}"))
            }
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContentSource {
    CanonicalMessageBlock {
        component: CanonicalContentComponent,
        locator: CanonicalContentLocator,
        block_index: ContentBlockIndex,
    },
    LivePublicationPrefix {
        component: PublicationContentComponent,
        stream_id: PublicationStreamId,
        message_id: MessageId,
        attempt_id: AttemptId,
        turn_id: TurnId,
        publication_request_id: RequestId,
        block_index: ContentBlockIndex,
    },
    /// The effective system instructions one Session configuration commit
    /// installed, retained with its Journal change fact.
    ConfigurationInstructions {
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        journal_sequence: u64,
    },
    /// The JSON catalog of the Tools and Skills one Session configuration
    /// commit added, changed or removed, with their before and after states,
    /// retained with its Journal change fact.
    ConfigurationCatalog {
        #[schemars(range(max = 9_007_199_254_740_991_u64))]
        journal_sequence: u64,
    },
}
impl ContentSource {
    #[must_use]
    pub const fn todo_effects(locator: CanonicalContentLocator) -> Self {
        Self::CanonicalMessageBlock {
            component: CanonicalContentComponent::TodoEffects,
            locator,
            block_index: ContentBlockIndex::new(0),
        }
    }

    /// The store key of the instructions a configuration change fact retains.
    pub const CONFIGURATION_INSTRUCTIONS: &'static str = "configuration_instructions";
    /// The store key of the catalog a configuration change fact retains.
    pub const CONFIGURATION_CATALOG: &'static str = "configuration_catalog";

    #[must_use]
    pub fn key(&self) -> (&'static str, std::borrow::Cow<'_, str>, u32) {
        match self {
            Self::CanonicalMessageBlock {
                component,
                locator,
                block_index,
            } => (component.key(), locator.key(), block_index.get()),
            Self::LivePublicationPrefix {
                component,
                stream_id,
                block_index,
                ..
            } => (
                match component {
                    PublicationContentComponent::Payload => "live",
                    PublicationContentComponent::BlockMetadata => "live_block_metadata",
                },
                std::borrow::Cow::Borrowed(stream_id.as_str()),
                block_index.get(),
            ),
            Self::ConfigurationInstructions { journal_sequence } => (
                Self::CONFIGURATION_INSTRUCTIONS,
                std::borrow::Cow::Owned(journal_sequence.to_string()),
                0,
            ),
            Self::ConfigurationCatalog { journal_sequence } => (
                Self::CONFIGURATION_CATALOG,
                std::borrow::Cow::Owned(journal_sequence.to_string()),
                0,
            ),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContentRef {
    pub conversation_id: ConversationId,
    pub source: ContentSource,
    pub representation: ContentRepresentation,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    /// Immutable sources use revision 1. For `LivePublicationPrefix` this is
    /// the committed frame sequence plus one, with exact H verified against
    /// the retained staging frontier index and projection release cut.
    pub content_revision: u64,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub readable_end: u64,
}
impl ContentRef {
    /// The retained instructions of the configuration change fact at
    /// `journal_sequence`, `bytes` long.
    #[must_use]
    pub fn configuration_instructions(
        conversation_id: ConversationId,
        journal_sequence: u64,
        bytes: u64,
    ) -> Self {
        Self::configuration(
            conversation_id,
            ContentSource::ConfigurationInstructions { journal_sequence },
            bytes,
        )
    }

    /// The retained catalog of the configuration change fact at
    /// `journal_sequence`, `bytes` long.
    #[must_use]
    pub fn configuration_catalog(
        conversation_id: ConversationId,
        journal_sequence: u64,
        bytes: u64,
    ) -> Self {
        Self::configuration(
            conversation_id,
            ContentSource::ConfigurationCatalog { journal_sequence },
            bytes,
        )
    }

    fn configuration(conversation_id: ConversationId, source: ContentSource, bytes: u64) -> Self {
        Self {
            conversation_id,
            source,
            representation: ContentRepresentation::Utf8Text,
            content_revision: 1,
            readable_end: bytes,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContentChunk {
    pub content_ref: ContentRef,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub offset: u64,
    pub data_base64: String,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub end_offset: u64,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub readable_end: u64,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub next_offset: Option<u64>,
    pub complete: bool,
}

/// Native P-derived finite display descriptor; byte authority remains in `ContentRefs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LiveBlockHeader {
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub position: u64,
    pub block_index: ContentBlockIndex,
    pub kind: String,
    pub assembled: bool,
    pub content: Vec<ContentRef>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LiveBlockHeaderPage {
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub total: u64,
    pub headers: Vec<LiveBlockHeader>,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub next_offset: Option<u64>,
}

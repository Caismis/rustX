use super::metadata::{MetadataFragment, ReadCutMap};
use crate::observation::content::ContentRef;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CanonicalForegroundReadCut {
    pub locator: crate::observation::content::CanonicalContentLocator,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublicationFrontier {
    pub stream_id: rustx_types::runtime::identity::PublicationStreamId,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewSources {
    pub canonical_foreground: Option<CanonicalForegroundReadCut>,
    pub conversation_id: rustx_types::runtime::identity::ConversationId,
    pub activation_id: Option<rustx_types::runtime::identity::SubagentId>,
    pub live: Option<PublicationFrontier>,
    pub through: u64,
    /// Immutable durable descriptor frontier captured with this display cut.
    pub source_cut: Option<crate::observation::ObservationReadCut>,
    #[schemars(with = "std::collections::BTreeMap<String, u64>")]
    pub domain_revisions: MetadataFragment<ReadCutMap<u64>>,
    #[schemars(
        with = "std::collections::BTreeMap<String, rustx_types::runtime::identity::ObservationCollectionCut>"
    )]
    pub collection_cuts:
        MetadataFragment<ReadCutMap<rustx_types::runtime::identity::ObservationCollectionCut>>,
}

impl ViewSources {
    #[must_use]
    pub fn domain_owner(domain: &str) -> &str {
        match domain.split_once('.') {
            Some(("attempt", "model")) => "attempt.model",
            Some(("attempt", "foreground")) => "attempt.foreground",
            Some(("attempt", suffix)) if suffix.starts_with("model.") => "attempt.model",
            Some((owner, _)) => owner,
            None => domain,
        }
    }
    #[must_use]
    pub fn domain_revision(&self, domain: &str) -> u64 {
        self.domain_revisions.domain_revision(domain)
    }

    #[must_use]
    pub fn history(source: crate::observation::ObservationReadCut) -> Self {
        Self {
            canonical_foreground: None,
            conversation_id: source.read.conversation_id.clone(),
            activation_id: None,
            live: None,
            through: source.read.journal,
            source_cut: Some(source),
            domain_revisions: MetadataFragment::default(),
            collection_cuts: MetadataFragment::default(),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContentBinding {
    /// Projection-owned structural selection inside `CanonicalJsonV1` bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<Vec<String>>,
    pub path: Vec<String>,
    #[schemars(with = "ContentRef")]
    pub content_ref: Arc<ContentRef>,
    pub deferred: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CollectionFrontier {
    pub domain: String,
    pub revision: u64,
    pub total: u64,
    pub loaded: u64,
    pub next_offset: Option<u64>,
}
/// Original JSON key evidence for a field selected by a bounded ordinal locator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckpointKey {
    pub path: Vec<String>,
    pub preview: String,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub encoded_bytes: u64,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckpointPageItem {
    /// Whether a finite actionable summary includes its complete request body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_complete: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<CheckpointKey>,
    pub offset: u64,
    pub identity: String,
    pub value: Option<serde_json::Value>,
    pub content: Vec<ContentBinding>,
    pub deferred: bool,
}

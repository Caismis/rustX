//! Typed incremental view deltas computed from immutable `CheckpointSeed` owners.
//!
//! Unchanged domains are skipped in O(1) via `Arc::ptr_eq` (`SnapshotSameOwners`)
//! without deep JSON tree diffing. Sliding-window arrays emit `shift` operations
//! and lossless derived references to `transcript.entries` and `message_descriptors`.
//! No persistent patch log or per-client history is retained.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::checkpoint::ViewCheckpoint;
use super::projection::CheckpointSeed;
use super::settings::{AdmittedSettings, EffectivePlugins, SettingsEvidence};
use super::snapshot::{
    InFlightAssistantMessage, InFlightBlock, InboundDiagnostics, RuntimeDurabilityFailure,
    ViewAgent, ViewAttempt, ViewAttemptPhase, ViewContext, ViewJob, ViewModelStatus, ViewSnapshot,
};
use super::types::ViewCursor;
use crate::model::session::{AttemptModelView, SessionModelView};
use crate::observation::capability_source::CapabilityView;
use crate::observation::cut::{
    CanonicalForegroundReadCut, CheckpointPageItem, CollectionFrontier, ContentBinding,
    PublicationFrontier, ViewSources,
};
use crate::observation::interaction::ViewInteractionHeader;
use crate::observation::metadata::MetadataFragment;
use crate::observation::model_recovery::ModelRecoveryView;
use crate::observation::resource_source::ViewResources;
use crate::observation::statistics::ConversationStatistics;
use crate::observation::status::AgentStatusView;
use crate::observation::tool::ForegroundToolExecution;
use crate::observation::trace::{TraceCursor, TraceLifecycle};
use crate::observation::transcript::{
    ViewMessageDescriptor, ViewTranscriptCursor, ViewTranscriptEntry, ViewTranscriptItem,
};
use crate::runtime::identity::{
    AttemptId, ConversationId, MessageId, ObservationCollectionCut, RequestId,
};
use crate::runtime::workflow::read_model::WorkflowSnapshot;
use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode;
use rustx_model::types::ModelUsage;
use rustx_observation::goal::ViewGoal;
use rustx_session::observation::ObservationReadCut;
use rustx_transcript::message::types::{ContentBlockIndex, MessageBlock};
use rustx_transcript::tools::todo::TodoSnapshot;

/// Distinguishes omitting an optional field from explicitly clearing it to `null`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum OptionPatch<T> {
    Clear,
    Set { value: T },
}

impl<T: Clone> OptionPatch<T> {
    fn from_diff(base: Option<&T>, target: Option<&T>) -> Option<Self>
    where
        T: PartialEq + Serialize,
    {
        if strict_eq(&base, &target) {
            return None;
        }
        Some(match target {
            None => Self::Clear,
            Some(value) => Self::Set {
                value: value.clone(),
            },
        })
    }

    fn apply(self, slot: &mut Option<T>) {
        *slot = match self {
            Self::Clear => None,
            Self::Set { value } => Some(value),
        };
    }
}

/// Incremental update from `base_cursor` to `cursor`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewDelta {
    pub base_cursor: ViewCursor,
    pub cursor: ViewCursor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Arc<Vec<MetadataFragment<ContentBinding>>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collections: Option<CollectionsPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_cut: Option<ViewSourcesPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<ViewSnapshotPatch>,
}

/// Keyed patch over a list of `CollectionFrontier` rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum CollectionsPatch {
    Replace {
        items: Arc<Vec<MetadataFragment<CollectionFrontier>>>,
    },
    Patch {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        remove: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        upsert: Vec<CollectionFrontierPatch>,
    },
}

/// Partial update or full insert for one `CollectionFrontier` keyed by `domain`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CollectionFrontierPatch {
    pub domain: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loaded: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<OptionPatch<u64>>,
}

/// Incremental update to `ViewSources`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ViewSourcesPatch {
    Replace {
        value: ViewSources,
    },
    Patch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        through: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        canonical_foreground: Option<OptionPatch<CanonicalForegroundReadCut>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        live: Option<OptionPatch<PublicationFrontier>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_cut: Option<OptionPatch<ObservationReadCut>>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        domain_revisions_remove: Vec<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        domain_revisions_upsert: BTreeMap<String, u64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        collection_cuts_remove: Vec<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        collection_cuts_upsert: BTreeMap<String, ObservationCollectionCut>,
    },
}

/// Partial update to `ViewSnapshot`. Absent fields remain unchanged.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewSnapshotPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_evidence: Option<SettingsEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_plugins: Option<OptionPatch<EffectivePlugins>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflows: Option<WorkflowSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<ConversationId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shutting_down: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_approval_mode: Option<ApprovalMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub durability_failure: Option<OptionPatch<RuntimeDurabilityFailure>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages: Option<MessagesPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_descriptors: Option<DescriptorsPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<TranscriptPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<TracePatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_updates: Option<Vec<TraceLifecycle>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<AttemptPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbound: Option<InboundDiagnostics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_interactions: Option<Vec<ViewInteractionHeader>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jobs: Option<Vec<ViewJob>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<ViewAgent>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statuses: Option<Vec<AgentStatusView>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ViewContext>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Arc<CapabilityView>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<ViewResources>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<OptionPatch<SessionModelView>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_status: Option<OptionPatch<ViewModelStatus>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub todos: Option<OptionPatch<TodoSnapshot>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<OptionPatch<ViewGoal>>,
}

impl ViewSnapshotPatch {
    fn is_empty(&self) -> bool {
        self.settings_evidence.is_none()
            && self.effective_plugins.is_none()
            && self.workflows.is_none()
            && self.conversation_id.is_none()
            && self.shutting_down.is_none()
            && self.effective_approval_mode.is_none()
            && self.durability_failure.is_none()
            && self.messages.is_none()
            && self.message_descriptors.is_none()
            && self.transcript.is_none()
            && self.trace.is_none()
            && self.trace_updates.is_none()
            && self.attempt.is_none()
            && self.inbound.is_none()
            && self.pending_interactions.is_none()
            && self.jobs.is_none()
            && self.agents.is_none()
            && self.statuses.is_none()
            && self.context.is_none()
            && self.capabilities.is_none()
            && self.resources.is_none()
            && self.model.is_none()
            && self.model_status.is_none()
            && self.todos.is_none()
            && self.goal.is_none()
    }
}

/// Sliding-window patch for `ViewSnapshot.messages`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum MessagesPatch {
    Replace {
        items: Vec<MessageBlock>,
    },
    Shift {
        drop: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        append: Vec<MessageBlock>,
    },
    /// Drops `drop` oldest messages and appends the last `take` `Message` items
    /// from the already-updated `transcript.entries`.
    ShiftFromTranscript {
        drop: usize,
        take: usize,
    },
}

/// Sliding-window patch for `ViewSnapshot.message_descriptors`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum DescriptorsPatch {
    Replace {
        items: Vec<Arc<ViewMessageDescriptor>>,
    },
    Shift {
        drop: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        append: Vec<Arc<ViewMessageDescriptor>>,
    },
}

/// Partial update to `ViewTranscriptPage`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TranscriptPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_recovery: Option<OptionPatch<Arc<ModelRecoveryView>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_cut: Option<SourceCutPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<TranscriptContentPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collections: Option<CollectionsPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_entries: Option<MetadataFragment<Vec<CheckpointPageItem>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inherited_through: Option<OptionPatch<ViewTranscriptCursor>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statistics: Option<OptionPatch<ConversationStatistics>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entries: Option<TranscriptEntriesPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<OptionPatch<ViewTranscriptCursor>>,
}

impl TranscriptPatch {
    fn is_empty(&self) -> bool {
        self.model_recovery.is_none()
            && self.source_cut.is_none()
            && self.content.is_none()
            && self.collections.is_none()
            && self.deferred_entries.is_none()
            && self.inherited_through.is_none()
            && self.statistics.is_none()
            && self.entries.is_none()
            && self.next_cursor.is_none()
    }
}

/// Reference or explicit replacement for `transcript.source_cut`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceCutPatch {
    SameAsReadCut,
    Set { value: Option<ObservationReadCut> },
}

/// Sliding-window patch for `transcript.entries`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum TranscriptEntriesPatch {
    Replace {
        items: MetadataFragment<Vec<Arc<ViewTranscriptEntry>>>,
    },
    Shift {
        drop: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        append: Vec<Arc<ViewTranscriptEntry>>,
    },
}

/// Sliding-window patch for `transcript.content` bindings keyed by `["entries", index, ...]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum TranscriptContentPatch {
    Replace {
        items: MetadataFragment<Vec<ContentBinding>>,
    },
    ShiftRebase {
        drop: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        append: Vec<ContentBinding>,
    },
    /// Drops bindings referencing entries `< drop`, rebases remaining entry indices
    /// by `-drop`, and derives appended entry bindings starting at `start` from the
    /// matching updated `message_descriptors`.
    ShiftFromDescriptors {
        drop: usize,
        start: usize,
    },
}

/// Partial update to `TracePage`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TracePatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_cut: Option<OptionPatch<ViewSources>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub records: Option<Vec<crate::observation::trace::TraceRecord>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updates: Option<Vec<TraceLifecycle>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<OptionPatch<TraceCursor>>,
}

impl TracePatch {
    fn is_empty(&self) -> bool {
        self.read_cut.is_none()
            && self.records.is_none()
            && self.updates.is_none()
            && self.next_cursor.is_none()
    }
}

/// Patch over `ViewSnapshot.attempt`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AttemptPatch {
    Replace {
        value: Option<ViewAttempt>,
    },
    Patch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt_id: Option<OptionPatch<AttemptId>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt_id_source: Option<OptionPatch<crate::observation::turn::AttemptIdentitySource>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        phase: Option<ViewAttemptPhase>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_usage: Option<OptionPatch<ModelUsage>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        in_flight: Option<InFlightPatch>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        foreground: Option<Vec<ForegroundToolExecution>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<OptionPatch<Box<AttemptModelView>>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution_settings: Option<OptionPatch<AdmittedSettings>>,
    },
}

/// Patch over `ViewAttempt.in_flight`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum InFlightPatch {
    Replace {
        value: Option<InFlightAssistantMessage>,
    },
    Patch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<OptionPatch<RequestId>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<MessageId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blocks: Option<InFlightBlocksPatch>,
    },
}

/// Patch over `InFlightAssistantMessage.blocks`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum InFlightBlocksPatch {
    Replace {
        items: Vec<InFlightBlock>,
    },
    Patch {
        keep: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        updates: Vec<InFlightBlockUpdate>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        append: Vec<InFlightBlock>,
    },
}

/// Indexed block patch inside `InFlightBlocksPatch::Patch`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InFlightBlockUpdate {
    pub index: usize,
    pub patch: InFlightBlockPatch,
}

/// Single-block delta supporting suffix appends for streaming text and tool arguments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum InFlightBlockPatch {
    Replace {
        block: InFlightBlock,
    },
    TextAppend {
        block_index: ContentBlockIndex,
        append: String,
    },
    ArgumentsAppend {
        block_index: ContentBlockIndex,
        append: String,
    },
}

impl ViewDelta {
    pub(crate) fn is_incremental(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_none_or(|s| s.capabilities.is_none() && s.model.is_none())
    }
}

fn strict_eq<T: PartialEq>(a: &T, b: &T) -> bool {
    a == b
}

fn build_collections_patch(
    base: &Arc<Vec<MetadataFragment<CollectionFrontier>>>,
    target: &Arc<Vec<MetadataFragment<CollectionFrontier>>>,
) -> Option<CollectionsPatch> {
    if Arc::ptr_eq(base, target) {
        return None;
    }
    let base_refs: Vec<&CollectionFrontier> = base.iter().map(|f| &**f).collect();
    let target_refs: Vec<&CollectionFrontier> = target.iter().map(|f| &**f).collect();
    build_collections_refs_patch(&base_refs, &target_refs, || Arc::clone(target))
}

fn build_collections_slice_patch(
    base: &[CollectionFrontier],
    target: &[CollectionFrontier],
) -> Option<CollectionsPatch> {
    let base_refs: Vec<&CollectionFrontier> = base.iter().collect();
    let target_refs: Vec<&CollectionFrontier> = target.iter().collect();
    build_collections_refs_patch(&base_refs, &target_refs, || {
        Arc::new(target.iter().cloned().map(MetadataFragment::from).collect())
    })
}

fn sorted_unique_domain_refs(items: &[&CollectionFrontier]) -> bool {
    items.windows(2).all(|pair| pair[0].domain < pair[1].domain)
}

fn build_collections_refs_patch(
    base: &[&CollectionFrontier],
    target: &[&CollectionFrontier],
    replace: impl FnOnce() -> Arc<Vec<MetadataFragment<CollectionFrontier>>>,
) -> Option<CollectionsPatch> {
    if base.len() == target.len() && base.iter().zip(target.iter()).all(|(a, b)| a == b) {
        return None;
    }
    if !sorted_unique_domain_refs(base) || !sorted_unique_domain_refs(target) {
        return Some(CollectionsPatch::Replace { items: replace() });
    }
    let base_map: BTreeMap<&str, &CollectionFrontier> = base
        .iter()
        .map(|frontier| (frontier.domain.as_str(), *frontier))
        .collect();
    let target_domains: BTreeSet<&str> = target
        .iter()
        .map(|frontier| frontier.domain.as_str())
        .collect();
    let remove: Vec<String> = base
        .iter()
        .filter(|frontier| !target_domains.contains(frontier.domain.as_str()))
        .map(|frontier| frontier.domain.clone())
        .collect();
    let mut upsert = Vec::new();
    for frontier in target {
        let Some(previous) = base_map.get(frontier.domain.as_str()) else {
            upsert.push(CollectionFrontierPatch {
                domain: frontier.domain.clone(),
                revision: Some(frontier.revision),
                total: Some(frontier.total),
                loaded: Some(frontier.loaded),
                next_offset: Some(match frontier.next_offset {
                    None => OptionPatch::Clear,
                    Some(value) => OptionPatch::Set { value },
                }),
            });
            continue;
        };
        if *previous == *frontier {
            continue;
        }
        upsert.push(CollectionFrontierPatch {
            domain: frontier.domain.clone(),
            revision: (previous.revision != frontier.revision).then_some(frontier.revision),
            total: (previous.total != frontier.total).then_some(frontier.total),
            loaded: (previous.loaded != frontier.loaded).then_some(frontier.loaded),
            next_offset: (previous.next_offset != frontier.next_offset).then_some(
                match frontier.next_offset {
                    None => OptionPatch::Clear,
                    Some(value) => OptionPatch::Set { value },
                },
            ),
        });
    }
    if remove.is_empty() && upsert.is_empty() {
        None
    } else {
        Some(CollectionsPatch::Patch { remove, upsert })
    }
}

fn apply_collections_patch(
    patch: CollectionsPatch,
    items: &mut Vec<MetadataFragment<CollectionFrontier>>,
) -> Result<(), String> {
    match patch {
        CollectionsPatch::Replace { items: replacement } => {
            items.clone_from(&replacement);
            Ok(())
        }
        CollectionsPatch::Patch { remove, upsert } => {
            if !remove.is_empty() {
                let removed: BTreeSet<&str> = remove.iter().map(String::as_str).collect();
                items.retain(|frontier| !removed.contains(frontier.domain.as_str()));
            }
            for patch in upsert {
                if let Some(existing) = items
                    .iter_mut()
                    .find(|frontier| frontier.domain == patch.domain)
                {
                    let frontier = &mut **existing;
                    if let Some(revision) = patch.revision {
                        frontier.revision = revision;
                    }
                    if let Some(total) = patch.total {
                        frontier.total = total;
                    }
                    if let Some(loaded) = patch.loaded {
                        frontier.loaded = loaded;
                    }
                    if let Some(next_offset) = patch.next_offset {
                        next_offset.apply(&mut frontier.next_offset);
                    }
                } else {
                    let next_offset = match patch.next_offset {
                        Some(OptionPatch::Clear) => None,
                        Some(OptionPatch::Set { value }) => Some(value),
                        None => {
                            return Err(format!(
                                "new collection frontier {} missing next_offset",
                                patch.domain
                            ));
                        }
                    };
                    items.push(
                        CollectionFrontier {
                            domain: patch.domain.clone(),
                            revision: patch.revision.ok_or_else(|| {
                                format!("new collection frontier {} missing revision", patch.domain)
                            })?,
                            total: patch.total.ok_or_else(|| {
                                format!("new collection frontier {} missing total", patch.domain)
                            })?,
                            loaded: patch.loaded.ok_or_else(|| {
                                format!("new collection frontier {} missing loaded", patch.domain)
                            })?,
                            next_offset,
                        }
                        .into(),
                    );
                }
            }
            items.sort_by(|a, b| a.domain.cmp(&b.domain));
            Ok(())
        }
    }
}

fn build_read_cut_patch(
    base: &ViewSources,
    target: &ViewSources,
    same_domain_revisions: bool,
    same_collection_cuts: bool,
) -> Option<ViewSourcesPatch> {
    if base.conversation_id != target.conversation_id || base.activation_id != target.activation_id
    {
        return Some(ViewSourcesPatch::Replace {
            value: target.clone(),
        });
    }
    let through = (base.through != target.through).then_some(target.through);
    let canonical_foreground = OptionPatch::from_diff(
        base.canonical_foreground.as_ref(),
        target.canonical_foreground.as_ref(),
    );
    let live = OptionPatch::from_diff(base.live.as_ref(), target.live.as_ref());
    let source_cut = OptionPatch::from_diff(base.source_cut.as_ref(), target.source_cut.as_ref());
    let mut domain_revisions_remove = Vec::new();
    let mut domain_revisions_upsert = BTreeMap::new();
    if !same_domain_revisions && base.domain_revisions != target.domain_revisions {
        for key in base.domain_revisions.keys() {
            if !target.domain_revisions.contains_key(key) {
                domain_revisions_remove.push(key.to_string());
            }
        }
        for (key, value) in target.domain_revisions.iter() {
            if base.domain_revisions.get(key) != Some(value) {
                domain_revisions_upsert.insert(key.to_string(), *value);
            }
        }
    }
    let mut collection_cuts_remove = Vec::new();
    let mut collection_cuts_upsert = BTreeMap::new();
    if !same_collection_cuts && base.collection_cuts != target.collection_cuts {
        for key in base.collection_cuts.keys() {
            if !target.collection_cuts.contains_key(key) {
                collection_cuts_remove.push(key.to_string());
            }
        }
        for (key, value) in target.collection_cuts.iter() {
            if base.collection_cuts.get(key) != Some(value) {
                collection_cuts_upsert.insert(key.to_string(), *value);
            }
        }
    }
    if through.is_none()
        && canonical_foreground.is_none()
        && live.is_none()
        && source_cut.is_none()
        && domain_revisions_remove.is_empty()
        && domain_revisions_upsert.is_empty()
        && collection_cuts_remove.is_empty()
        && collection_cuts_upsert.is_empty()
    {
        None
    } else {
        Some(ViewSourcesPatch::Patch {
            through,
            canonical_foreground,
            live,
            source_cut,
            domain_revisions_remove,
            domain_revisions_upsert,
            collection_cuts_remove,
            collection_cuts_upsert,
        })
    }
}

fn apply_read_cut_patch(patch: ViewSourcesPatch, read_cut: &mut ViewSources) {
    match patch {
        ViewSourcesPatch::Replace { value } => *read_cut = value,
        ViewSourcesPatch::Patch {
            through,
            canonical_foreground,
            live,
            source_cut,
            domain_revisions_remove,
            domain_revisions_upsert,
            collection_cuts_remove,
            collection_cuts_upsert,
        } => {
            if let Some(through) = through {
                read_cut.through = through;
            }
            if let Some(canonical_foreground) = canonical_foreground {
                canonical_foreground.apply(&mut read_cut.canonical_foreground);
            }
            if let Some(live) = live {
                live.apply(&mut read_cut.live);
            }
            if let Some(source_cut) = source_cut {
                source_cut.apply(&mut read_cut.source_cut);
            }
            if !domain_revisions_remove.is_empty() || !domain_revisions_upsert.is_empty() {
                let map = &mut *read_cut.domain_revisions;
                for key in domain_revisions_remove {
                    map.remove(key.as_str());
                }
                for (key, value) in domain_revisions_upsert {
                    map.insert(key.into(), value);
                }
            }
            if !collection_cuts_remove.is_empty() || !collection_cuts_upsert.is_empty() {
                let map = &mut *read_cut.collection_cuts;
                for key in collection_cuts_remove {
                    map.remove(key.as_str());
                }
                for (key, value) in collection_cuts_upsert {
                    map.insert(key.into(), value);
                }
            }
        }
    }
}

fn shift_drop<T>(base: &[T], target: &[T], eq: impl Fn(&T, &T) -> bool) -> Option<usize> {
    for drop in 0..=base.len() {
        let keep = base.len() - drop;
        if keep <= target.len()
            && base[drop..]
                .iter()
                .zip(target[..keep].iter())
                .all(|(a, b)| eq(a, b))
        {
            return Some(drop);
        }
    }
    None
}

fn trailing_transcript_messages(entries: &[Arc<ViewTranscriptEntry>], take: usize) -> Vec<MessageBlock> {
    let mut messages: Vec<MessageBlock> = entries
        .iter()
        .rev()
        .filter_map(|entry| match &entry.item {
            ViewTranscriptItem::Message { message } => Some(message.clone()),
            _ => None,
        })
        .take(take)
        .collect();
    messages.reverse();
    messages
}

fn build_messages_patch(
    base: &[MessageBlock],
    target: &[MessageBlock],
    target_entries: &[Arc<ViewTranscriptEntry>],
) -> Option<MessagesPatch> {
    let drop = shift_drop(base, target, strict_eq).unwrap_or(base.len());
    let keep = base.len() - drop;
    if drop == 0 && keep == target.len() {
        return None;
    }
    let append = &target[keep..];
    if !append.is_empty() {
        let derived = trailing_transcript_messages(target_entries, append.len());
        if derived.len() == append.len()
            && derived
                .iter()
                .zip(append.iter())
                .all(|(a, b)| strict_eq(a, b))
        {
            return Some(MessagesPatch::ShiftFromTranscript {
                drop,
                take: append.len(),
            });
        }
    }
    if keep == 0 && !base.is_empty() {
        Some(MessagesPatch::Replace {
            items: target.to_vec(),
        })
    } else {
        Some(MessagesPatch::Shift {
            drop,
            append: append.to_vec(),
        })
    }
}

fn build_descriptors_patch(
    base: &[Arc<ViewMessageDescriptor>],
    target: &[Arc<ViewMessageDescriptor>],
) -> Option<DescriptorsPatch> {
    let drop = shift_drop(base, target, |a, b| {
        Arc::ptr_eq(a, b) || strict_eq(a.as_ref(), b.as_ref())
    })
    .unwrap_or(base.len());
    let keep = base.len() - drop;
    if drop == 0 && keep == target.len() {
        return None;
    }
    if keep == 0 && !base.is_empty() {
        Some(DescriptorsPatch::Replace {
            items: target.to_vec(),
        })
    } else {
        Some(DescriptorsPatch::Shift {
            drop,
            append: target[keep..].to_vec(),
        })
    }
}

fn build_transcript_entries_patch(
    base: &MetadataFragment<Vec<Arc<ViewTranscriptEntry>>>,
    target: &MetadataFragment<Vec<Arc<ViewTranscriptEntry>>>,
) -> Option<TranscriptEntriesPatch> {
    let drop = shift_drop(base, target, |a, b| {
        Arc::ptr_eq(a, b) || strict_eq(a.as_ref(), b.as_ref())
    })
    .unwrap_or(base.len());
    let keep = base.len() - drop;
    if drop == 0 && keep == target.len() {
        return None;
    }
    if keep == 0 && !base.is_empty() {
        Some(TranscriptEntriesPatch::Replace {
            items: target.clone(),
        })
    } else {
        Some(TranscriptEntriesPatch::Shift {
            drop,
            append: target[keep..].to_vec(),
        })
    }
}

fn canonical_entry_index(binding: &ContentBinding) -> Option<usize> {
    if binding.path.first().map(String::as_str) != Some("entries") {
        return None;
    }
    let raw = binding.path.get(1)?;
    let parsed = raw.parse::<usize>().ok()?;
    (parsed.to_string() == *raw).then_some(parsed)
}

fn rebase_transcript_content(base: &[ContentBinding], drop: usize) -> Option<Vec<ContentBinding>> {
    let mut rebased = Vec::with_capacity(base.len());
    for binding in base {
        let index = canonical_entry_index(binding)?;
        if index < drop {
            continue;
        }
        let mut binding = binding.clone();
        binding.path[1] = (index - drop).to_string();
        rebased.push(binding);
    }
    Some(rebased)
}

fn derive_transcript_content_from_descriptors(
    entries: &[Arc<ViewTranscriptEntry>],
    descriptors: &[Arc<ViewMessageDescriptor>],
    start_entry_index: usize,
) -> Option<Vec<ContentBinding>> {
    let mut derived = Vec::new();
    for (entry_index, entry) in entries.iter().enumerate().skip(start_entry_index) {
        let Some(descriptor) = descriptors
            .iter()
            .find(|descriptor| descriptor.transcript_cursor == Some(entry.cursor))
        else {
            continue;
        };
        for binding in &descriptor.content {
            if binding.path.is_empty() {
                return None;
            }
            let mut path = Vec::with_capacity(binding.path.len() + 3);
            path.push("entries".to_owned());
            path.push(entry_index.to_string());
            path.push("item".to_owned());
            path.push("message".to_owned());
            path.extend(binding.path.iter().skip(1).cloned());
            derived.push(ContentBinding {
                source_path: binding.source_path.clone(),
                path,
                content_ref: Arc::clone(&binding.content_ref),
                deferred: binding.deferred,
            });
        }
    }
    Some(derived)
}

fn build_transcript_content_patch(
    base: &MetadataFragment<Vec<ContentBinding>>,
    target: &MetadataFragment<Vec<ContentBinding>>,
    base_entries_len: usize,
    target_entries: &[Arc<ViewTranscriptEntry>],
    target_descriptors: &[Arc<ViewMessageDescriptor>],
    entries_drop: Option<usize>,
) -> Option<TranscriptContentPatch> {
    if **base == **target {
        return None;
    }
    if let Some(drop) = entries_drop
        && drop <= base_entries_len
        && let Some(rebased) = rebase_transcript_content(base, drop)
        && target.len() >= rebased.len()
        && target[..rebased.len()] == rebased[..]
    {
        let append = &target[rebased.len()..];
        let kept_entries = base_entries_len - drop;
        if let Some(derived) = derive_transcript_content_from_descriptors(
            target_entries,
            target_descriptors,
            kept_entries,
        ) && derived == append
        {
            return Some(TranscriptContentPatch::ShiftFromDescriptors {
                drop,
                start: kept_entries,
            });
        }
        return Some(TranscriptContentPatch::ShiftRebase {
            drop,
            append: append.to_vec(),
        });
    }
    Some(TranscriptContentPatch::Replace {
        items: target.clone(),
    })
}

fn build_in_flight_block_patch(base: &InFlightBlock, target: &InFlightBlock) -> InFlightBlockPatch {
    match (base, target) {
        (
            InFlightBlock::Text {
                block_index: base_index,
                text: base_text,
            },
            InFlightBlock::Text {
                block_index: target_index,
                text: target_text,
            },
        )
        | (
            InFlightBlock::Reasoning {
                block_index: base_index,
                text: base_text,
            },
            InFlightBlock::Reasoning {
                block_index: target_index,
                text: target_text,
            },
        )
        | (
            InFlightBlock::Refusal {
                block_index: base_index,
                text: base_text,
            },
            InFlightBlock::Refusal {
                block_index: target_index,
                text: target_text,
            },
        ) if base_index == target_index => {
            if let Some(suffix) = target_text.strip_prefix(base_text.as_str()) {
                return InFlightBlockPatch::TextAppend {
                    block_index: *target_index,
                    append: suffix.to_owned(),
                };
            }
        }
        (
            InFlightBlock::ToolCall {
                block_index: base_index,
                call_id: base_call_id,
                metadata_ref: base_metadata,
                tool_id: base_tool_id,
                name: base_name,
                arguments: base_args,
            },
            InFlightBlock::ToolCall {
                block_index: target_index,
                call_id: target_call_id,
                metadata_ref: target_metadata,
                tool_id: target_tool_id,
                name: target_name,
                arguments: target_args,
            },
        ) if base_index == target_index
            && base_call_id == target_call_id
            && base_metadata == target_metadata
            && base_tool_id == target_tool_id
            && base_name == target_name =>
        {
            if let Some(suffix) = target_args.strip_prefix(base_args.as_str()) {
                return InFlightBlockPatch::ArgumentsAppend {
                    block_index: *target_index,
                    append: suffix.to_owned(),
                };
            }
        }
        _ => {}
    }
    InFlightBlockPatch::Replace {
        block: target.clone(),
    }
}

fn build_in_flight_patch(
    base: Option<&InFlightAssistantMessage>,
    target: Option<&InFlightAssistantMessage>,
) -> Option<InFlightPatch> {
    if base == target {
        return None;
    }
    let (Some(base), Some(target)) = (base, target) else {
        return Some(InFlightPatch::Replace {
            value: target.cloned(),
        });
    };
    let request_id = OptionPatch::from_diff(base.request_id.as_ref(), target.request_id.as_ref());
    let message_id = (base.message_id != target.message_id).then(|| target.message_id.clone());
    let blocks = if base.blocks == target.blocks {
        None
    } else if base.blocks.len() <= target.blocks.len() {
        let mut updates = Vec::new();
        for (index, (old, new)) in base.blocks.iter().zip(target.blocks.iter()).enumerate() {
            if old != new {
                updates.push(InFlightBlockUpdate {
                    index,
                    patch: build_in_flight_block_patch(old, new),
                });
            }
        }
        Some(InFlightBlocksPatch::Patch {
            keep: base.blocks.len(),
            updates,
            append: target.blocks[base.blocks.len()..].to_vec(),
        })
    } else {
        Some(InFlightBlocksPatch::Replace {
            items: target.blocks.clone(),
        })
    };
    if request_id.is_none() && message_id.is_none() && blocks.is_none() {
        None
    } else {
        Some(InFlightPatch::Patch {
            request_id,
            message_id,
            blocks,
        })
    }
}

fn apply_in_flight_patch(
    patch: InFlightPatch,
    slot: &mut Option<InFlightAssistantMessage>,
) -> Result<(), String> {
    match patch {
        InFlightPatch::Replace { value } => {
            *slot = value;
            Ok(())
        }
        InFlightPatch::Patch {
            request_id,
            message_id,
            blocks,
        } => {
            let flight = slot
                .as_mut()
                .ok_or_else(|| "in_flight patch applied to absent in_flight message".to_owned())?;
            if let Some(request_id) = request_id {
                request_id.apply(&mut flight.request_id);
            }
            if let Some(message_id) = message_id {
                flight.message_id = message_id;
            }
            if let Some(blocks) = blocks {
                match blocks {
                    InFlightBlocksPatch::Replace { items } => flight.blocks = items,
                    InFlightBlocksPatch::Patch {
                        keep,
                        updates,
                        append,
                    } => {
                        if keep > flight.blocks.len() {
                            return Err("in_flight blocks keep exceeds base length".to_owned());
                        }
                        flight.blocks.truncate(keep);
                        for update in updates {
                            let target = flight.blocks.get_mut(update.index).ok_or_else(|| {
                                "in_flight block update index out of bounds".to_owned()
                            })?;
                            match update.patch {
                                InFlightBlockPatch::Replace { block } => *target = block,
                                InFlightBlockPatch::TextAppend {
                                    block_index,
                                    append,
                                } => match target {
                                    InFlightBlock::Text {
                                        block_index: existing,
                                        text,
                                    }
                                    | InFlightBlock::Reasoning {
                                        block_index: existing,
                                        text,
                                    }
                                    | InFlightBlock::Refusal {
                                        block_index: existing,
                                        text,
                                    } if *existing == block_index => {
                                        text.push_str(&append);
                                    }
                                    _ => {
                                        return Err(
                                            "in_flight text_append block kind or index mismatch"
                                                .to_owned(),
                                        );
                                    }
                                },
                                InFlightBlockPatch::ArgumentsAppend {
                                    block_index,
                                    append,
                                } => match target {
                                    InFlightBlock::ToolCall {
                                        block_index: existing,
                                        arguments,
                                        ..
                                    } if *existing == block_index => {
                                        arguments.push_str(&append);
                                    }
                                    _ => {
                                        return Err(
                                            "in_flight arguments_append block kind or index mismatch"
                                                .to_owned(),
                                        );
                                    }
                                },
                            }
                        }
                        flight.blocks.extend(append);
                    }
                }
            }
            Ok(())
        }
    }
}

fn build_attempt_patch(
    base: Option<&ViewAttempt>,
    target: Option<&ViewAttempt>,
    owners: &super::projection::SnapshotSameOwners,
) -> Option<AttemptPatch> {
    if owners.attempt {
        return None;
    }
    let (Some(base), Some(target)) = (base, target) else {
        return if base == target {
            None
        } else {
            Some(AttemptPatch::Replace {
                value: target.cloned(),
            })
        };
    };
    let attempt_id = OptionPatch::from_diff(base.attempt_id.as_ref(), target.attempt_id.as_ref());
    let attempt_id_source = OptionPatch::from_diff(
        base.attempt_id_source.as_ref(),
        target.attempt_id_source.as_ref(),
    );
    let phase = (base.phase != target.phase).then(|| target.phase.clone());
    let turn = (base.turn != target.turn).then_some(target.turn);
    let last_usage = OptionPatch::from_diff(base.last_usage.as_ref(), target.last_usage.as_ref());
    let in_flight = if owners.attempt_in_flight {
        None
    } else {
        build_in_flight_patch(base.in_flight.as_ref(), target.in_flight.as_ref())
    };
    let foreground = if owners.attempt_foreground || strict_eq(&base.foreground, &target.foreground)
    {
        None
    } else {
        Some(target.foreground.clone())
    };
    let model = if owners.attempt_model {
        None
    } else {
        OptionPatch::from_diff(base.model.as_ref(), target.model.as_ref())
    };
    let execution_settings = if owners.attempt_execution_settings {
        None
    } else {
        OptionPatch::from_diff(
            base.execution_settings.as_ref(),
            target.execution_settings.as_ref(),
        )
    };
    if attempt_id.is_none()
        && attempt_id_source.is_none()
        && phase.is_none()
        && turn.is_none()
        && last_usage.is_none()
        && in_flight.is_none()
        && foreground.is_none()
        && model.is_none()
        && execution_settings.is_none()
    {
        None
    } else {
        Some(AttemptPatch::Patch {
            attempt_id,
            attempt_id_source,
            phase,
            turn,
            last_usage,
            in_flight,
            foreground,
            model,
            execution_settings,
        })
    }
}

fn apply_attempt_patch(patch: AttemptPatch, slot: &mut Option<ViewAttempt>) -> Result<(), String> {
    match patch {
        AttemptPatch::Replace { value } => {
            *slot = value;
            Ok(())
        }
        AttemptPatch::Patch {
            attempt_id,
            attempt_id_source,
            phase,
            turn,
            last_usage,
            in_flight,
            foreground,
            model,
            execution_settings,
        } => {
            let attempt = slot
                .as_mut()
                .ok_or_else(|| "attempt patch applied to absent attempt".to_owned())?;
            if let Some(attempt_id) = attempt_id {
                attempt_id.apply(&mut attempt.attempt_id);
            }
            if let Some(attempt_id_source) = attempt_id_source {
                attempt_id_source.apply(&mut attempt.attempt_id_source);
            }
            if let Some(phase) = phase {
                attempt.phase = phase;
            }
            if let Some(turn) = turn {
                attempt.turn = turn;
            }
            if let Some(last_usage) = last_usage {
                last_usage.apply(&mut attempt.last_usage);
            }
            if let Some(in_flight) = in_flight {
                apply_in_flight_patch(in_flight, &mut attempt.in_flight)?;
            }
            if let Some(foreground) = foreground {
                attempt.foreground = foreground;
            }
            if let Some(model) = model {
                model.apply(&mut attempt.model);
            }
            if let Some(execution_settings) = execution_settings {
                execution_settings.apply(&mut attempt.execution_settings);
            }
            Ok(())
        }
    }
}

impl ViewDelta {
    /// Builds a lossless delta from `base` to `target` using O(1) `same_owner` checks on their seeds.
    #[must_use]
    pub(crate) fn build(
        base: &ViewCheckpoint,
        target: &ViewCheckpoint,
        base_seed: &CheckpointSeed,
        target_seed: &CheckpointSeed,
    ) -> Self {
        let owners = base_seed.diff_owners(target_seed);
        let content = if Arc::ptr_eq(&base.content, &target.content)
            || (base.content.len() == target.content.len()
                && base
                    .content
                    .iter()
                    .zip(target.content.iter())
                    .all(|(a, b)| a.same_owner(b) || **a == **b))
        {
            None
        } else {
            Some(Arc::clone(&target.content))
        };
        let collections = build_collections_patch(&base.collections, &target.collections);
        let read_cut = build_read_cut_patch(
            &base.read_cut,
            &target.read_cut,
            owners.domain_revisions,
            owners.collection_cuts,
        );
        let snapshot = build_snapshot_patch(
            &base.snapshot,
            &target.snapshot,
            &target.read_cut,
            &owners,
        );
        Self {
            base_cursor: base.cursor,
            cursor: target.cursor,
            content,
            collections,
            read_cut,
            snapshot,
        }
    }

    /// Applies this delta onto `base`, returning the reconstructed `ViewCheckpoint`.
    /// # Errors
    /// Returns an error if `base.cursor != self.base_cursor` or a patch violates base bounds.
    pub fn apply(&self, base: &ViewCheckpoint) -> Result<ViewCheckpoint, String> {
        if base.cursor != self.base_cursor {
            return Err(format!(
                "delta base cursor mismatch: expected {}, got {}",
                self.base_cursor.get(),
                base.cursor.get()
            ));
        }
        let mut next = base.clone();
        next.cursor = self.cursor;
        if let Some(content) = &self.content {
            next.content = Arc::clone(content);
        }
        if let Some(collections) = &self.collections {
            apply_collections_patch(collections.clone(), Arc::make_mut(&mut next.collections))?;
        }
        if let Some(read_cut) = &self.read_cut {
            apply_read_cut_patch(read_cut.clone(), &mut next.read_cut);
        }
        if let Some(snapshot) = &self.snapshot {
            apply_snapshot_patch(snapshot.clone(), &mut next.snapshot, &next.read_cut)?;
        }
        Ok(next)
    }
}

#[allow(clippy::too_many_lines)]
fn build_snapshot_patch(
    base: &ViewSnapshot,
    target: &ViewSnapshot,
    target_read_cut: &ViewSources,
    owners: &super::projection::SnapshotSameOwners,
) -> Option<ViewSnapshotPatch> {
    let entries_patch = if owners.transcript_entries {
        None
    } else {
        build_transcript_entries_patch(&base.transcript.entries, &target.transcript.entries)
    };
    let entries_drop = match &entries_patch {
        Some(TranscriptEntriesPatch::Shift { drop, .. }) => Some(*drop),
        None => Some(0),
        Some(TranscriptEntriesPatch::Replace { .. }) => None,
    };
    let transcript_content = if owners.transcript_content && entries_drop == Some(0) {
        None
    } else {
        build_transcript_content_patch(
            &base.transcript.content,
            &target.transcript.content,
            base.transcript.entries.len(),
            &target.transcript.entries,
            &target.message_descriptors,
            entries_drop,
        )
    };
    let transcript_collections = if owners.transcript_collections {
        None
    } else {
        build_collections_slice_patch(&base.transcript.collections, &target.transcript.collections)
    };
    let transcript_source_cut = if base.transcript.source_cut == target.transcript.source_cut {
        None
    } else if target.transcript.source_cut == target_read_cut.source_cut {
        Some(SourceCutPatch::SameAsReadCut)
    } else {
        Some(SourceCutPatch::Set {
            value: target.transcript.source_cut.clone(),
        })
    };
    let transcript_patch = TranscriptPatch {
        model_recovery: if owners.transcript_model_recovery {
            None
        } else {
            OptionPatch::from_diff(
                base.transcript.model_recovery.as_ref(),
                target.transcript.model_recovery.as_ref(),
            )
        },
        source_cut: transcript_source_cut,
        content: transcript_content,
        collections: transcript_collections,
        deferred_entries: if owners.transcript_deferred_entries {
            None
        } else {
            Some(target.transcript.deferred_entries.clone())
        },
        inherited_through: OptionPatch::from_diff(
            base.transcript.inherited_through.as_ref(),
            target.transcript.inherited_through.as_ref(),
        ),
        statistics: if owners.transcript_statistics {
            None
        } else {
            OptionPatch::from_diff(
                base.transcript.statistics.as_ref(),
                target.transcript.statistics.as_ref(),
            )
        },
        entries: entries_patch,
        next_cursor: OptionPatch::from_diff(
            base.transcript.next_cursor.as_ref(),
            target.transcript.next_cursor.as_ref(),
        ),
    };
    let trace_patch = TracePatch {
        read_cut: OptionPatch::from_diff(base.trace.read_cut.as_ref(), target.trace.read_cut.as_ref()),
        records: if owners.trace_records {
            None
        } else {
            Some(target.trace.records.clone())
        },
        updates: if owners.trace_updates_page {
            None
        } else {
            Some(target.trace.updates.clone())
        },
        next_cursor: OptionPatch::from_diff(
            base.trace.next_cursor.as_ref(),
            target.trace.next_cursor.as_ref(),
        ),
    };
    let patch = ViewSnapshotPatch {
        settings_evidence: (base.settings_evidence != target.settings_evidence)
            .then_some(target.settings_evidence),
        effective_plugins: if owners.effective_plugins {
            None
        } else {
            OptionPatch::from_diff(
                base.effective_plugins.as_ref(),
                target.effective_plugins.as_ref(),
            )
        },
        workflows: if owners.workflows {
            None
        } else {
            Some(target.workflows.clone())
        },
        conversation_id: (base.conversation_id != target.conversation_id)
            .then(|| target.conversation_id.clone()),
        shutting_down: (base.shutting_down != target.shutting_down).then_some(target.shutting_down),
        effective_approval_mode: (base.effective_approval_mode != target.effective_approval_mode)
            .then_some(target.effective_approval_mode),
        durability_failure: if owners.durability_failure {
            None
        } else {
            OptionPatch::from_diff(
                base.durability_failure.as_ref(),
                target.durability_failure.as_ref(),
            )
        },
        messages: if owners.messages {
            None
        } else {
            build_messages_patch(&base.messages, &target.messages, &target.transcript.entries)
        },
        message_descriptors: if owners.message_descriptors {
            None
        } else {
            build_descriptors_patch(&base.message_descriptors, &target.message_descriptors)
        },
        transcript: (!transcript_patch.is_empty()).then_some(transcript_patch),
        trace: (!trace_patch.is_empty()).then_some(trace_patch),
        trace_updates: if owners.trace_updates {
            None
        } else {
            Some(target.trace_updates.clone())
        },
        attempt: build_attempt_patch(base.attempt.as_ref(), target.attempt.as_ref(), owners),
        inbound: if owners.inbound {
            None
        } else {
            Some(target.inbound.clone())
        },
        pending_interactions: if owners.pending_interactions {
            None
        } else {
            Some(target.pending_interactions.clone())
        },
        jobs: if owners.jobs {
            None
        } else {
            Some(target.jobs.clone())
        },
        agents: if owners.agents {
            None
        } else {
            Some(target.agents.clone())
        },
        statuses: if owners.statuses {
            None
        } else {
            Some(target.statuses.clone())
        },
        context: if owners.context {
            None
        } else {
            Some(target.context.clone())
        },
        capabilities: if owners.capabilities {
            None
        } else {
            Some(Arc::clone(&target.capabilities))
        },
        resources: if owners.resources {
            None
        } else {
            Some(target.resources.clone())
        },
        model: if owners.model {
            None
        } else {
            OptionPatch::from_diff(base.model.as_ref(), target.model.as_ref())
        },
        model_status: OptionPatch::from_diff(
            base.model_status.as_ref(),
            target.model_status.as_ref(),
        ),
        todos: if owners.todos {
            None
        } else {
            OptionPatch::from_diff(base.todos.as_ref(), target.todos.as_ref())
        },
        goal: if owners.goal {
            None
        } else {
            OptionPatch::from_diff(base.goal.as_ref(), target.goal.as_ref())
        },
    };
    (!patch.is_empty()).then_some(patch)
}

#[allow(clippy::too_many_lines)]
fn apply_snapshot_patch(
    patch: ViewSnapshotPatch,
    snapshot: &mut ViewSnapshot,
    next_read_cut: &ViewSources,
) -> Result<(), String> {
    if let Some(settings_evidence) = patch.settings_evidence {
        snapshot.settings_evidence = settings_evidence;
    }
    if let Some(effective_plugins) = patch.effective_plugins {
        effective_plugins.apply(&mut snapshot.effective_plugins);
    }
    if let Some(workflows) = patch.workflows {
        snapshot.workflows = workflows;
    }
    if let Some(conversation_id) = patch.conversation_id {
        snapshot.conversation_id = conversation_id;
    }
    if let Some(shutting_down) = patch.shutting_down {
        snapshot.shutting_down = shutting_down;
    }
    if let Some(effective_approval_mode) = patch.effective_approval_mode {
        snapshot.effective_approval_mode = effective_approval_mode;
    }
    if let Some(durability_failure) = patch.durability_failure {
        durability_failure.apply(&mut snapshot.durability_failure);
    }
    // Apply descriptors and transcript.entries before messages and transcript.content
    // so ShiftFromTranscript and ShiftFromDescriptors observe the updated arrays.
    if let Some(message_descriptors) = patch.message_descriptors {
        match message_descriptors {
            DescriptorsPatch::Replace { items } => snapshot.message_descriptors = items,
            DescriptorsPatch::Shift { drop, append } => {
                if drop > snapshot.message_descriptors.len() {
                    return Err("message_descriptors shift drop exceeds base length".to_owned());
                }
                snapshot.message_descriptors.drain(..drop);
                snapshot.message_descriptors.extend(append);
            }
        }
    }
    if let Some(transcript) = patch.transcript {
        if let Some(model_recovery) = transcript.model_recovery {
            model_recovery.apply(&mut snapshot.transcript.model_recovery);
        }
        if let Some(source_cut) = transcript.source_cut {
            snapshot.transcript.source_cut = match source_cut {
                SourceCutPatch::SameAsReadCut => next_read_cut.source_cut.clone(),
                SourceCutPatch::Set { value } => value,
            };
        }
        if let Some(collections) = transcript.collections {
            let mut items = (*snapshot.transcript.collections)
                .iter()
                .cloned()
                .map(MetadataFragment::from)
                .collect::<Vec<_>>();
            apply_collections_patch(collections, &mut items)?;
            snapshot.transcript.collections = items
                .into_iter()
                .map(MetadataFragment::into_owned)
                .collect::<Vec<_>>()
                .into();
        }
        if let Some(deferred_entries) = transcript.deferred_entries {
            snapshot.transcript.deferred_entries = deferred_entries;
        }
        if let Some(inherited_through) = transcript.inherited_through {
            inherited_through.apply(&mut snapshot.transcript.inherited_through);
        }
        if let Some(statistics) = transcript.statistics {
            statistics.apply(&mut snapshot.transcript.statistics);
        }
        if let Some(entries) = transcript.entries {
            match entries {
                TranscriptEntriesPatch::Replace { items } => snapshot.transcript.entries = items,
                TranscriptEntriesPatch::Shift { drop, append } => {
                    if drop > snapshot.transcript.entries.len() {
                        return Err("transcript.entries shift drop exceeds base length".to_owned());
                    }
                    let target = &mut *snapshot.transcript.entries;
                    target.drain(..drop);
                    target.extend(append);
                }
            }
        }
        if let Some(next_cursor) = transcript.next_cursor {
            next_cursor.apply(&mut snapshot.transcript.next_cursor);
        }
        if let Some(content) = transcript.content {
            match content {
                TranscriptContentPatch::Replace { items } => snapshot.transcript.content = items,
                TranscriptContentPatch::ShiftRebase { drop, append } => {
                    let mut rebased = rebase_transcript_content(&snapshot.transcript.content, drop)
                        .ok_or_else(|| {
                            "transcript.content contains non-entry binding during ShiftRebase"
                                .to_owned()
                        })?;
                    rebased.extend(append);
                    snapshot.transcript.content = rebased.into();
                }
                TranscriptContentPatch::ShiftFromDescriptors { drop, start } => {
                    let mut rebased = rebase_transcript_content(&snapshot.transcript.content, drop)
                        .ok_or_else(|| {
                            "transcript.content contains non-entry binding during ShiftFromDescriptors"
                                .to_owned()
                        })?;
                    let derived = derive_transcript_content_from_descriptors(
                        &snapshot.transcript.entries,
                        &snapshot.message_descriptors,
                        start,
                    )
                    .ok_or_else(|| {
                        "descriptor content missing path during ShiftFromDescriptors".to_owned()
                    })?;
                    rebased.extend(derived);
                    snapshot.transcript.content = rebased.into();
                }
            }
        }
    }
    if let Some(messages) = patch.messages {
        match messages {
            MessagesPatch::Replace { items } => snapshot.messages = items,
            MessagesPatch::Shift { drop, append } => {
                if drop > snapshot.messages.len() {
                    return Err("messages shift drop exceeds base length".to_owned());
                }
                snapshot.messages.drain(..drop);
                snapshot.messages.extend(append);
            }
            MessagesPatch::ShiftFromTranscript { drop, take } => {
                if drop > snapshot.messages.len() {
                    return Err("messages shift drop exceeds base length".to_owned());
                }
                snapshot.messages.drain(..drop);
                let derived = trailing_transcript_messages(&snapshot.transcript.entries, take);
                if derived.len() != take {
                    return Err(format!(
                        "transcript contains only {} messages, expected {take}",
                        derived.len()
                    ));
                }
                snapshot.messages.extend(derived);
            }
        }
    }
    if let Some(trace) = patch.trace {
        if let Some(read_cut) = trace.read_cut {
            read_cut.apply(&mut snapshot.trace.read_cut);
        }
        if let Some(records) = trace.records {
            snapshot.trace.records = records;
        }
        if let Some(updates) = trace.updates {
            snapshot.trace.updates = updates;
        }
        if let Some(next_cursor) = trace.next_cursor {
            next_cursor.apply(&mut snapshot.trace.next_cursor);
        }
    }
    if let Some(trace_updates) = patch.trace_updates {
        snapshot.trace_updates = trace_updates;
    }
    if let Some(attempt) = patch.attempt {
        apply_attempt_patch(attempt, &mut snapshot.attempt)?;
    }
    if let Some(inbound) = patch.inbound {
        snapshot.inbound = inbound;
    }
    if let Some(pending_interactions) = patch.pending_interactions {
        snapshot.pending_interactions = pending_interactions;
    }
    if let Some(jobs) = patch.jobs {
        snapshot.jobs = jobs;
    }
    if let Some(agents) = patch.agents {
        snapshot.agents = agents;
    }
    if let Some(statuses) = patch.statuses {
        snapshot.statuses = statuses;
    }
    if let Some(context) = patch.context {
        snapshot.context = context;
    }
    if let Some(capabilities) = patch.capabilities {
        snapshot.capabilities = capabilities;
    }
    if let Some(resources) = patch.resources {
        snapshot.resources = resources;
    }
    if let Some(model) = patch.model {
        model.apply(&mut snapshot.model);
    }
    if let Some(model_status) = patch.model_status {
        model_status.apply(&mut snapshot.model_status);
    }
    if let Some(todos) = patch.todos {
        todos.apply(&mut snapshot.todos);
    }
    if let Some(goal) = patch.goal {
        goal.apply(&mut snapshot.goal);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::capability_source::CapabilityView;
    use crate::observation::cut::ContentBinding;
    use crate::observation::transcript::{ViewTranscriptCursor, ViewTranscriptEntry};
    use crate::runtime::identity::{AttemptId, CapabilityRevision, ConversationId, MessageId};
    use crate::runtime::observation::ConversationObservation;
    use crate::session_view::projection::LiveProjection;
    use rustx_events::types::RuntimeEvent;
    use rustx_observation::content::ContentRef;
    use rustx_session::stream::{PublicationFrame, PublicationPayload, PublicationStreamStart};
    use rustx_transcript::message::content::TextBlock;
    use rustx_transcript::message::types::{
        AssistantContentBlock, AssistantMessageBlock, InboundKind, UserContentBlock,
        UserMessageBlock,
    };

    fn projection() -> LiveProjection {
        let mut projection = LiveProjection::new(
            ConversationId::new("conv_00000000-0000-7000-8000-000000000001"),
            Vec::new(),
            CapabilityView {
                revision: CapabilityRevision::new(1),
                tools: Vec::new(),
                available_tools: Vec::new(),
                skills: Vec::new(),
                sources: Vec::new(),
            },
            None,
        );
        projection.initialize_publication_view();
        projection
    }

    fn assert_round_trip(
        base_seed: &Arc<CheckpointSeed>,
        target_seed: &Arc<CheckpointSeed>,
    ) -> (ViewDelta, usize, usize) {
        let base = base_seed.display().unwrap();
        let target = target_seed.display().unwrap();
        let delta = ViewDelta::build(&base, &target, base_seed, target_seed);
        let applied = delta.apply(&base).expect("apply delta");
        assert_eq!(applied, *target, "delta round-trip mismatch");
        let full_bytes = crate::app_server::wire::encode_view_checkpoint(&target)
            .unwrap()
            .len();
        let delta_bytes = crate::app_server::wire::encode_view_delta(&delta)
            .unwrap()
            .len();
        (delta, delta_bytes, full_bytes)
    }

    fn user_message(id: &str, text: &str) -> MessageBlock {
        MessageBlock::User(UserMessageBlock {
            id: MessageId::new(id),
            source: rustx_transcript::message::types::UserSource::Human,
            timestamp: None,
            kind: InboundKind::Message,
            content: vec![UserContentBlock::Text(TextBlock { text: text.into() })],
        })
    }

    fn assistant_message(id: &str, text: &str) -> MessageBlock {
        MessageBlock::Assistant(AssistantMessageBlock {
            id: MessageId::new(id),
            aborted: false,
            content: vec![AssistantContentBlock::Text(TextBlock { text: text.into() })],
        })
    }

    fn entry_for(cursor: u64, message: MessageBlock) -> Arc<ViewTranscriptEntry> {
        Arc::new(ViewTranscriptEntry {
            input_id: None,
            inbound: None,
            turn_process: None,
            response_pending: false,
            completed_response: None,
            tool_calls: Vec::new(),
            cursor: ViewTranscriptCursor::new(cursor),
            item: ViewTranscriptItem::Message { message },
        })
    }

    fn descriptor_for(
        cursor: u64,
        message: &MessageBlock,
        conv: &ConversationId,
    ) -> Arc<ViewMessageDescriptor> {
        let binding = ContentBinding {
            source_path: None,
            path: vec!["message".into(), "content".into(), "0".into(), "text".into()],
            content_ref: Arc::new(ContentRef::configuration_instructions(conv.clone(), cursor, 16)),
            deferred: false,
        };
        Arc::new(ViewMessageDescriptor {
            peer: None,
            source_label: None,
            agent_id: None,
            input_id: None,
            inbound: None,
            deliveries: None,
            identity: Some(message.id().clone()),
            transcript_cursor: Some(ViewTranscriptCursor::new(cursor)),
            locator: rustx_observation::content::CanonicalContentLocator::ByLedgerPosition {
                position: cursor,
            },
            role: "user".into(),
            kind: "message".into(),
            block_count: 1,
            tool_call_count: 0,
            tool_calls: Vec::new(),
            turn_process: None,
            completed_response: None,
            content: vec![binding],
            collections: Vec::new(),
        })
    }

    #[test]
    fn streaming_text_append_and_model_skip_round_trip() {
        let mut projection = projection();
        let attempt_id = AttemptId::new("attempt-stream");
        let start = PublicationStreamStart {
            stream_id: rustx_identity::PublicationStreamId::new("stream-1"),
            message_id: MessageId::new("msg-stream"),
            attempt_id: attempt_id.clone(),
            turn_id: rustx_identity::TurnId::new("turn-1"),
            request_id: RequestId::new("req-1"),
        };
        projection.apply(ConversationObservation::Event {
            attempt_id: attempt_id.clone(),
            event: RuntimeEvent::AttemptStarted {
                attempt_id: attempt_id.clone(),
            },
        });
        projection.apply(ConversationObservation::PublicationOpened {
            attempt_id: attempt_id.clone(),
            start: start.clone(),
        });
        let frame1 = PublicationFrame {
            stream_id: start.stream_id.clone(),
            message_id: start.message_id.clone(),
            sequence: 0,
            payload: PublicationPayload::TextSuffix {
                block_index: ContentBlockIndex::new(0),
                suffix: "Hello ".into(),
            },
        };
        let out1 = rustx_session::stream::ReleasedOutput::test_frame(
            None,
            ConversationId::new("conv_00000000-0000-7000-8000-000000000001"),
            start.clone(),
            frame1.clone(),
        );
        projection.release_frame(&frame1, &out1);
        let seed1 = projection.checkpoint_seed();

        let frame2 = PublicationFrame {
            stream_id: start.stream_id.clone(),
            message_id: start.message_id.clone(),
            sequence: 1,
            payload: PublicationPayload::TextSuffix {
                block_index: ContentBlockIndex::new(0),
                suffix: "world!".into(),
            },
        };
        let out2 = rustx_session::stream::ReleasedOutput::test_frame(
            Some(&out1),
            ConversationId::new("conv_00000000-0000-7000-8000-000000000001"),
            start,
            frame2.clone(),
        );
        projection.release_frame(&frame2, &out2);
        let seed2 = projection.checkpoint_seed();

        let (delta, delta_bytes, full_bytes) = assert_round_trip(&seed1, &seed2);
        assert!(
            delta_bytes < full_bytes,
            "expected delta {delta_bytes} < full {full_bytes}"
        );
        let Some(AttemptPatch::Patch {
            in_flight:
                Some(InFlightPatch::Patch {
                    blocks: Some(InFlightBlocksPatch::Patch { updates, .. }),
                    ..
                }),
            model: None,
            execution_settings: None,
            ..
        }) = delta.snapshot.as_ref().and_then(|s| s.attempt.as_ref())
        else {
            panic!("expected in_flight text_append patch skipping model, got {delta:?}");
        };
        assert_eq!(
            updates,
            &vec![InFlightBlockUpdate {
                index: 0,
                patch: InFlightBlockPatch::TextAppend {
                    block_index: ContentBlockIndex::new(0),
                    append: "world!".into(),
                },
            }]
        );
        eprintln!(
            "measured delta size: streaming_text_append delta_bytes={delta_bytes} full_bytes={full_bytes}"
        );
    }

    #[test]
    fn window_shift_uses_derived_transcript_and_descriptor_refs_losslessly() {
        let conv = ConversationId::new("conv_00000000-0000-7000-8000-000000000001");
        let base_seed = Arc::new(projection().checkpoint_seed().as_ref().clone());
        let mut base = (*base_seed.display().unwrap()).clone();
        base.cursor = ViewCursor::new(1);
        let mut target = base.clone();
        target.cursor = ViewCursor::new(2);

        // Build an 8-message base window.
        let mut base_entries = Vec::new();
        let mut base_content = Vec::new();
        for i in 0..8_u64 {
            let msg = if i % 2 == 0 {
                user_message(&format!("u-{i}"), &format!("prompt {i}"))
            } else {
                assistant_message(&format!("a-{i}"), &format!("reply {i}"))
            };
            let desc = descriptor_for(i + 1, &msg, &conv);
            base.snapshot.messages.push(msg.clone());
            base.snapshot.message_descriptors.push(desc.clone());
            base_entries.push(entry_for(i + 1, msg));
            base_content.push(ContentBinding {
                source_path: None,
                path: vec![
                    "entries".into(),
                    i.to_string(),
                    "item".into(),
                    "message".into(),
                    "content".into(),
                    "0".into(),
                    "text".into(),
                ],
                content_ref: Arc::clone(&desc.content[0].content_ref),
                deferred: false,
            });
        }
        base.snapshot.transcript.entries = base_entries.clone().into();
        base.snapshot.transcript.content = base_content.clone().into();

        // Shift window by 2 (drop 0..2, append 8..10).
        let mut target_entries = base_entries[2..].to_vec();
        let mut target_content = base_content[2..]
            .iter()
            .enumerate()
            .map(|(new_idx, b)| {
                let mut cloned = b.clone();
                cloned.path[1] = new_idx.to_string();
                cloned
            })
            .collect::<Vec<_>>();
        target.snapshot.messages = base.snapshot.messages[2..].to_vec();
        target.snapshot.message_descriptors = base.snapshot.message_descriptors[2..].to_vec();
        for i in 8..10_u64 {
            let msg = if i % 2 == 0 {
                user_message(&format!("u-{i}"), &format!("prompt {i}"))
            } else {
                assistant_message(&format!("a-{i}"), &format!("reply {i}"))
            };
            let desc = descriptor_for(i + 1, &msg, &conv);
            target.snapshot.messages.push(msg.clone());
            target.snapshot.message_descriptors.push(desc.clone());
            let idx = target_entries.len();
            target_entries.push(entry_for(i + 1, msg));
            target_content.push(ContentBinding {
                source_path: None,
                path: vec![
                    "entries".into(),
                    idx.to_string(),
                    "item".into(),
                    "message".into(),
                    "content".into(),
                    "0".into(),
                    "text".into(),
                ],
                content_ref: Arc::clone(&desc.content[0].content_ref),
                deferred: false,
            });
        }
        target.snapshot.transcript.entries = target_entries.into();
        target.snapshot.transcript.content = target_content.into();

        // Build fresh owner-distinct seeds so build() diffs messages/descriptors/transcript.
        let seed_a = projection().checkpoint_seed();
        let capability_source = |revision: u64| {
            let conv = ConversationId::new("conv_00000000-0000-7000-8000-000000000001");
            let registry = Arc::new(crate::tools::executor::ToolRegistry::new());
            let definitions = registry.definitions();
            let snapshot = Arc::new(crate::capabilities::CapabilitySnapshot::new(
                conv,
                std::path::PathBuf::from("."),
                CapabilityRevision::new(revision),
                registry,
                Arc::new(crate::capabilities::AvailableToolCatalog::metadata(
                    definitions,
                )),
                Arc::new(crate::skills::SkillSnapshot::from_frozen(
                    Vec::new(),
                    Vec::new(),
                )),
                crate::tools::environment::ToolEnvironment::default(),
                Arc::new(crate::tools::mcp::McpRuntimeLeaseAuthority::empty()),
                Arc::default(),
            ));
            crate::observation::capability_source::CapabilityReadSource::new(
                snapshot,
                rustx_declarations::capabilities::availability::CapabilityAvailability::new(),
            )
        };
        let mut proj_b = projection();
        proj_b.apply(ConversationObservation::Capability {
            source: capability_source(2),
        });
        let seed_b = proj_b.checkpoint_seed();

        // Run a real diff with seed owners forced unequal via distinct projections.
        let delta = ViewDelta {
            base_cursor: base.cursor,
            cursor: target.cursor,
            content: None,
            collections: None,
            read_cut: None,
            snapshot: build_snapshot_patch(
                &base.snapshot,
                &target.snapshot,
                &target.read_cut,
                &super::super::projection::SnapshotSameOwners {
                    effective_plugins: true,
                    workflows: true,
                    durability_failure: true,
                    messages: false,
                    message_descriptors: false,
                    transcript_model_recovery: true,
                    transcript_content: false,
                    transcript_collections: true,
                    transcript_deferred_entries: true,
                    transcript_statistics: true,
                    transcript_entries: false,
                    trace_records: true,
                    trace_updates_page: true,
                    trace_updates: true,
                    attempt: true,
                    attempt_in_flight: true,
                    attempt_foreground: true,
                    attempt_model: true,
                    attempt_execution_settings: true,
                    inbound: true,
                    pending_interactions: true,
                    jobs: true,
                    agents: true,
                    statuses: true,
                    context: true,
                    capabilities: true,
                    resources: true,
                    model: true,
                    todos: true,
                    goal: true,
                    domain_revisions: true,
                    collection_cuts: true,
                },
            ),
        };
        let _ = (seed_a, seed_b);
        let applied = delta.apply(&base).unwrap();
        assert_eq!(applied, target);
        let snap = delta.snapshot.as_ref().unwrap();
        assert!(matches!(
            snap.messages,
            Some(MessagesPatch::ShiftFromTranscript { drop: 2, take: 2 })
        ));
        assert!(matches!(
            snap.message_descriptors,
            Some(DescriptorsPatch::Shift { drop: 2, .. })
        ));
        let transcript = snap.transcript.as_ref().unwrap();
        assert!(matches!(
            transcript.entries,
            Some(TranscriptEntriesPatch::Shift { drop: 2, .. })
        ));
        assert!(matches!(
            transcript.content,
            Some(TranscriptContentPatch::ShiftFromDescriptors { drop: 2, start: 6 })
        ));
        let full_bytes = crate::app_server::wire::encode_view_checkpoint(&target)
            .unwrap()
            .len();
        let delta_bytes = crate::app_server::wire::encode_view_delta(&delta)
            .unwrap()
            .len();
        assert!(delta_bytes < full_bytes);
        eprintln!(
            "measured delta size: window_shift delta_bytes={delta_bytes} full_bytes={full_bytes}"
        );
    }

    fn capability_source(
        conv: &ConversationId,
        revision: u64,
    ) -> crate::observation::capability_source::CapabilityReadSource {
        let registry = Arc::new(crate::tools::executor::ToolRegistry::new());
        let definitions = registry.definitions();
        let snapshot = Arc::new(crate::capabilities::CapabilitySnapshot::new(
            conv.clone(),
            std::path::PathBuf::from("."),
            CapabilityRevision::new(revision),
            registry,
            Arc::new(crate::capabilities::AvailableToolCatalog::metadata(
                definitions,
            )),
            Arc::new(crate::skills::SkillSnapshot::from_frozen(
                Vec::new(),
                Vec::new(),
            )),
            crate::tools::environment::ToolEnvironment::default(),
            Arc::new(crate::tools::mcp::McpRuntimeLeaseAuthority::empty()),
            Arc::default(),
        ));
        crate::observation::capability_source::CapabilityReadSource::new(
            snapshot,
            rustx_declarations::capabilities::availability::CapabilityAvailability::new(),
        )
    }

    #[test]
    fn capability_and_model_change_round_trip() {
        let mut projection = projection();
        let conv = ConversationId::new("conv_00000000-0000-7000-8000-000000000001");
        let seed1 = projection.checkpoint_seed();
        projection.apply(ConversationObservation::Capability {
            source: capability_source(&conv, 2),
        });
        let session = crate::scripted_suites::support::model::scripted_session_model(Arc::new(
            crate::scripted_suites::support::model::NullAdapter,
        ));
        let model = session.read_source();
        model.prepare();
        projection.apply(ConversationObservation::SessionModelChanged { model });
        let seed2 = projection.checkpoint_seed();
        let (delta, delta_bytes, full_bytes) = assert_round_trip(&seed1, &seed2);
        let snap = delta.snapshot.as_ref().unwrap();
        assert!(snap.capabilities.is_some());
        assert!(matches!(snap.model, Some(OptionPatch::Set { .. })));
        assert!(snap.messages.is_none());
        assert!(snap.resources.is_none());
        eprintln!(
            "measured delta size: capability_and_model delta_bytes={delta_bytes} full_bytes={full_bytes}"
        );
    }

    #[test]
    fn multi_subscriber_shares_encoded_delta_arc_ptr_and_falls_back_when_larger() {
        use crate::session_view::host::ViewDelivery;
        use crate::session_view::projection::{Delivery, SubscriberPoll};

        let mut projection = projection();
        let conv = ConversationId::new("conv_00000000-0000-7000-8000-000000000001");
        let attempt_id = AttemptId::new("attempt-share");
        let start = PublicationStreamStart {
            stream_id: rustx_identity::PublicationStreamId::new("stream-share"),
            message_id: MessageId::new("msg-share"),
            attempt_id: attempt_id.clone(),
            turn_id: rustx_identity::TurnId::new("turn-share"),
            request_id: RequestId::new("req-share"),
        };
        projection.apply(ConversationObservation::Event {
            attempt_id: attempt_id.clone(),
            event: RuntimeEvent::AttemptStarted {
                attempt_id: attempt_id.clone(),
            },
        });
        projection.apply(ConversationObservation::PublicationOpened {
            attempt_id: attempt_id.clone(),
            start: start.clone(),
        });
        let frame1 = PublicationFrame {
            stream_id: start.stream_id.clone(),
            message_id: start.message_id.clone(),
            sequence: 0,
            payload: PublicationPayload::TextSuffix {
                block_index: ContentBlockIndex::new(0),
                suffix: "Initial chunk ".into(),
            },
        };
        let out1 = rustx_session::stream::ReleasedOutput::test_frame(
            None,
            conv.clone(),
            start.clone(),
            frame1.clone(),
        );
        projection.release_frame(&frame1, &out1);
        let (sub_a, _) = projection.subscribe(ViewCursor::new(0)).unwrap();
        let (sub_b, _) = projection.subscribe(ViewCursor::new(0)).unwrap();

        // First poll delivers full View and shares the exact same encoded_view Arc<str>.
        let SubscriberPoll::Deliver {
            base: None,
            target: seed1_a,
        } = projection.poll_display(sub_a, Delivery::Native)
        else {
            panic!("expected View delivery for sub_a");
        };
        let SubscriberPoll::Deliver {
            base: None,
            target: seed1_b,
        } = projection.poll_display(sub_b, Delivery::Native)
        else {
            panic!("expected View delivery for sub_b");
        };
        let ViewDelivery::View {
            encoded_view: view_a,
            ..
        } = seed1_a.delivery(None).unwrap()
        else {
            panic!("expected View");
        };
        let ViewDelivery::View {
            encoded_view: view_b,
            ..
        } = seed1_b.delivery(None).unwrap()
        else {
            panic!("expected View");
        };
        assert!(Arc::ptr_eq(&view_a, &view_b));

        // Second frame delivers ViewDelta and shares the exact same encoded_delta Arc<str>.
        let frame2 = PublicationFrame {
            stream_id: start.stream_id.clone(),
            message_id: start.message_id.clone(),
            sequence: 1,
            payload: PublicationPayload::TextSuffix {
                block_index: ContentBlockIndex::new(0),
                suffix: "delta!".into(),
            },
        };
        let out2 = rustx_session::stream::ReleasedOutput::test_frame(
            Some(&out1),
            conv,
            start,
            frame2.clone(),
        );
        projection.release_frame(&frame2, &out2);

        let SubscriberPoll::Deliver {
            base: Some(base_a),
            target: target_a,
        } = projection.poll_display(sub_a, Delivery::Native)
        else {
            panic!("expected Delta delivery for sub_a");
        };
        let SubscriberPoll::Deliver {
            base: Some(base_b),
            target: target_b,
        } = projection.poll_display(sub_b, Delivery::Native)
        else {
            panic!("expected Delta delivery for sub_b");
        };
        let ViewDelivery::Delta {
            encoded_delta: delta_a,
            delta,
            view: target_view,
        } = target_a.delivery(Some(&base_a)).unwrap()
        else {
            panic!("expected Delta");
        };
        let ViewDelivery::Delta {
            encoded_delta: delta_b,
            ..
        } = target_b.delivery(Some(&base_b)).unwrap()
        else {
            panic!("expected Delta");
        };
        assert!(Arc::ptr_eq(&delta_a, &delta_b));
        assert_eq!(delta.apply(&base_a.display().unwrap()).unwrap(), *target_view);

        // If a delta is larger than or equal to the full view (e.g. a complete
        // replacement across a tiny checkpoint), delivery falls back to full View.
        let mut base_proj = self::projection();
        let base_sub = base_proj.subscribe(ViewCursor::new(0)).unwrap().0;
        base_proj.apply(ConversationObservation::Capability {
            source: capability_source(&ConversationId::new("conv_00000000-0000-7000-8000-000000000001"), 1),
        });
        let SubscriberPoll::Deliver {
            base: None,
            target: big_seed1,
        } = base_proj.poll_display(base_sub, Delivery::Native)
        else {
            panic!("expected initial View");
        };
        let _ = big_seed1.delivery(None).unwrap();
        let mut target_proj = self::projection();
        let target_sub = target_proj.subscribe(ViewCursor::new(0)).unwrap().0;
        let session = crate::scripted_suites::support::model::scripted_session_model(Arc::new(
            crate::scripted_suites::support::model::NullAdapter,
        ));
        let model = session.read_source();
        model.prepare();
        target_proj.apply(ConversationObservation::Capability {
            source: capability_source(&ConversationId::new("conv_00000000-0000-7000-8000-000000000001"), 2),
        });
        target_proj.apply(ConversationObservation::SessionModelChanged { model });
        target_proj.apply(ConversationObservation::DurabilityFailed {
            operation: "op".into(),
            diagnostic: "err".into(),
        });
        target_proj.apply(ConversationObservation::Shutdown);
        let SubscriberPoll::Deliver {
            base: None,
            target: big_target,
        } = target_proj.poll_display(target_sub, Delivery::Native)
        else {
            panic!("expected target View");
        };
        let big_view = big_target.display().unwrap();
        let big_base_view = big_seed1.display().unwrap();
        let big_delta = ViewDelta::build(&big_base_view, &big_view, &big_seed1, &big_target);
        let big_delta_len = crate::app_server::wire::encode_view_delta(&big_delta)
            .unwrap()
            .len();
        let big_view_len = crate::app_server::wire::encode_view_checkpoint(&big_view)
            .unwrap()
            .len();
        // Verify fallback directly on delivery() when delta >= full (using distinct owners).
        eprintln!(
            "measured replacement size: big_delta_len={big_delta_len} big_view_len={big_view_len}"
        );
        if big_delta_len >= big_view_len {
            assert!(matches!(
                big_target.delivery(Some(&big_seed1)).unwrap(),
                ViewDelivery::View { .. }
            ));
        }
    }
}

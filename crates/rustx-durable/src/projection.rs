//! Immutable checkpoint content, activation lineage and idempotent local receipts.
mod lineage;
use chrono::{DateTime, Utc};
pub use lineage::LineageProjections;
use rustx_types::context::checkpoint::{
    CheckpointCandidate, CheckpointItem, CheckpointMessage, ProjectionActivation,
};
use rustx_types::context::occupancy::ContextOccupancy;
pub use rustx_types::context::resources::RequestHistoryCut;
use rustx_types::events::types::RuntimeEventEnvelope;
use rustx_types::runtime::identity::{AttemptId, CompactionOperationId, TurnId};
use rustx_types::runtime::types::TokenMeasurement;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// A fence in the existing execution Journal, not another execution state machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectionOwner {
    pub attempt_id: Option<AttemptId>,
    pub transition_sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectionCheckpoint {
    pub candidate: CheckpointCandidate,
    pub fingerprint: String,
    pub activation: ProjectionActivation,
    pub occupancy: Option<ContextOccupancy>,
}

/// A body continuation is pinned to the original activation and candidate digest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectionRecord {
    pub activation: ProjectionActivation,
    pub fingerprint: String,
    pub bytes: usize,
    pub pages: usize,
}

/// One bounded historical page selected under a single native read snapshot.
pub struct ProjectionTimelinePage {
    pub records: Vec<ProjectionRecord>,
    pub next_activation: Option<rustx_types::context::checkpoint::ProjectionActivationId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectionCommitReceipt {
    /// Only a fresh native transaction publishes its observation receipt.
    #[serde(skip)]
    pub newly_committed: bool,
    pub operation_id: CompactionOperationId,
    pub candidate_fingerprint: String,
    pub checkpoint: ProjectionCheckpoint,
    pub completed: RuntimeEventEnvelope,
}

/// Bounded exact evidence used to reconcile one orphaned proactive operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionRestartEvidence {
    /// A validated local atomic checkpoint/completion receipt exists.
    pub committed: bool,
    /// Last durably accepted contiguous fragment count, not provider usage.
    pub accepted_fragments: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectionCommitInput {
    pub direct: crate::DirectDeclarations,
    pub code_mode: Option<rustx_types::context::code_mode::CodeModeDirectory>,
    pub grant: rustx_types::runtime::cancellation::CompactionCommitGrant,
    pub operation_id: CompactionOperationId,
    pub candidate: CheckpointCandidate,
    /// Process-local completed-generation evidence for a native prefix.
    /// Serialized checkpoint records cannot manufacture this authority.
    pub prefix_proof: Option<crate::compaction_coverage::VerifiedPrefixCoverage>,
    pub owner: ProjectionOwner,
    pub tokens_before: TokenMeasurement,
    pub estimated_tokens_after: u64,
    pub occupancy: Option<ContextOccupancy>,
    pub turn_id: Option<TurnId>,
    pub timestamp: DateTime<Utc>,
}

/// Checkpoint evidence and explicit tool coordinates. The frozen manifest owns
/// the messages, including the provenance of every Derived occurrence.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckpointEvidence {
    pub checkpoint_id: rustx_types::runtime::identity::CheckpointId,
    pub fingerprint: String,
    pub prefix_coverage: Option<rustx_types::context::coverage::PrefixCoverage>,
    pub summary_metadata: Option<rustx_types::message::types::CompactionSummaryMetadata>,
    pub(crate) coordinates: std::collections::BTreeMap<
        usize,
        (
            Vec<rustx_types::context::checkpoint::ProjectedCallSource>,
            Option<rustx_types::context::checkpoint::CheckpointCallCoordinate>,
        ),
    >,
}

/// Frozen pre-start history. Request-start Context is intentionally outside this cut.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoricalModelInput {
    pub evidence: Option<std::sync::Arc<CheckpointEvidence>>,
    pub tool_associations: crate::model::occurrence::ToolAssociationHistory,
    pub cut: RequestHistoryCut,
    pub messages: rustx_types::model::selected_input::SelectedModelInput,
    pub input_manifest: rustx_types::model::selected_input::SelectedInputManifest,
    pub checkpoint_fingerprint: Option<std::sync::Arc<str>>,
}

impl ProjectionCheckpoint {
    fn matches_selected(
        &self,
        stored: &rustx_types::model::projected::DerivedModelMessage,
        selected: &rustx_types::model::projected::DerivedModelMessage,
    ) -> bool {
        use rustx_types::model::projected::{ProjectedMessage, ProjectedUserKind};
        if !matches!(
            stored.message,
            ProjectedMessage::User {
                kind: ProjectedUserKind::CompactionContext,
                ..
            }
        ) {
            return stored == selected;
        }
        let Some(owner) = selected.checkpoint_sources.single() else {
            return false;
        };
        selected.sources.is_empty()
            && selected.message == stored.message
            && selected.transformations == stored.transformations
            && owner.conversation_id == self.candidate.read_cut.conversation_id
            && owner.checkpoint_id == self.candidate.checkpoint_id
            && owner.content_digest == self.fingerprint
    }
}

impl HistoricalModelInput {
    pub(crate) fn reset_directory(&self, index: usize, item: &mut Cow<'_, CheckpointItem>) {
        use rustx_types::model::projected::{
            DerivedModelMessage, ProjectedMessage, SemanticTransformation,
        };
        let CheckpointMessage::Original(source) = &item.message else {
            return;
        };
        let Some(reset) = self
            .messages
            .get(index)
            .and_then(|message| message.as_canonical())
            .and_then(crate::lineage_remap::reset_directory)
        else {
            return;
        };
        let derived = DerivedModelMessage {
            message: ProjectedMessage::from(&reset),
            sources: [source.clone()].into(),
            checkpoint_sources: [].into(),
            transformations: vec![SemanticTransformation::CodeModeReset],
        };
        item.to_mut().message = CheckpointMessage::Derived(Box::new(derived));
    }

    /// # Errors
    /// Rejects request-only content in historical input.
    pub fn retained_items(
        &self,
        offset: usize,
    ) -> impl Iterator<Item = Result<CheckpointItem, crate::ConversationStoreError>> + '_ {
        use rustx_types::model::projected::FrozenModelInput;
        self.input_manifest
            .iter()
            .enumerate()
            .skip(offset)
            .map(|(index, frozen)| {
                let message = match frozen {
                    FrozenModelInput::Original(source) => {
                        CheckpointMessage::Original(source.clone())
                    }
                    FrozenModelInput::Derived(body) => CheckpointMessage::Derived(body.clone()),
                    FrozenModelInput::RequestOnly(_) => {
                        return Err(crate::ConversationStoreError::InvalidReference(
                            "request-only item in historical selection".into(),
                        ));
                    }
                };
                let (call_sources, result_call) = self
                    .evidence
                    .as_ref()
                    .and_then(|e| e.coordinates.get(&index))
                    .cloned()
                    .unwrap_or_default();
                let mut item = Cow::Owned(CheckpointItem {
                    message,
                    call_sources,
                    result_call,
                });
                self.reset_directory(index, &mut item);
                Ok(item.into_owned())
            })
    }

    /// Materialize checkpoint items only for an explicit compaction. Ordinary
    /// requests already own these references in their immutable input manifest.
    ///
    /// # Errors
    /// Returns an invalid-reference error for a different checkpoint, changed
    /// checkpoint content, or a noncanonical Tail occurrence.
    pub fn checkpoint_items(
        &self,
        checkpoint: Option<&ProjectionCheckpoint>,
    ) -> Result<Vec<rustx_types::context::checkpoint::CheckpointItem>, crate::ConversationStoreError>
    {
        self.checkpoint_occurrences(checkpoint, 0)?
            .map(|item| item.map(Cow::into_owned))
            .collect()
    }

    /// Visit a frozen projection in occurrence order without copying the checkpoint
    /// or constructing an additional manifest of all Tail references.
    /// # Errors
    /// Rejects a checkpoint or occurrence outside the frozen selection.
    pub(crate) fn checkpoint_occurrences<'a>(
        &'a self,
        checkpoint: Option<&'a ProjectionCheckpoint>,
        offset: usize,
    ) -> Result<
        impl Iterator<Item = Result<Cow<'a, CheckpointItem>, crate::ConversationStoreError>> + 'a,
        crate::ConversationStoreError,
    > {
        use rustx_types::model::projected::FrozenModelInput;
        if checkpoint.is_some_and(|p| p.activation.checkpoint_id != p.candidate.checkpoint_id)
            || checkpoint.map(|p| &p.candidate.checkpoint_id) != self.cut.checkpoint_id.as_ref()
            || checkpoint.map_or(
                rustx_types::context::checkpoint::ProjectionActivationId(0),
                |p| p.activation.activation,
            ) != self.cut.activation
            || checkpoint.map_or(rustx_types::context::resources::LedgerFrontier(0), |p| {
                p.candidate.base_frontier
            }) != self.cut.base_frontier
        {
            return Err(crate::ConversationStoreError::InvalidReference(
                "compaction items differ from the captured projection cut".into(),
            ));
        }
        if checkpoint.map(|p| p.fingerprint.as_str()) != self.checkpoint_fingerprint.as_deref()
            || checkpoint.is_some_and(|p| p.candidate.fingerprint() != p.fingerprint)
        {
            return Err(crate::ConversationStoreError::InvalidReference(
                "compaction checkpoint content differs from the captured history".into(),
            ));
        }
        let count = checkpoint.map_or(0, |p| p.candidate.items.len());
        let items = || {
            checkpoint
                .into_iter()
                .flat_map(|p| p.candidate.items.iter())
        };
        if count > self.input_manifest.len()
            || self.input_manifest.len() != self.messages.len()
            || offset > self.input_manifest.len()
        {
            return Err(crate::ConversationStoreError::InvalidReference(
                "compaction items exceed the selected input".into(),
            ));
        }
        for (item, frozen) in items().zip(self.input_manifest.iter()) {
            let item = item?;
            let same = match (&item.message, frozen) {
                (CheckpointMessage::Original(source), FrozenModelInput::Original(reference)) => {
                    source == reference
                }
                (CheckpointMessage::Derived(body), FrozenModelInput::Derived(value)) => {
                    checkpoint.is_some_and(|owner| owner.matches_selected(body, value))
                }
                _ => false,
            };
            if !same {
                return Err(crate::ConversationStoreError::InvalidReference(
                    "checkpoint occurrence differs from the frozen selection".into(),
                ));
            }
        }
        let tail = self
            .input_manifest
            .iter()
            .skip(count.max(offset))
            .map(|frozen| {
                let FrozenModelInput::Original(reference) = frozen else {
                    return Err(crate::ConversationStoreError::InvalidReference(
                        "historical Tail item is not canonical".into(),
                    ));
                };
                Ok(Cow::Owned(CheckpointItem {
                    message: CheckpointMessage::Original(reference.clone()),
                    call_sources: Vec::new(),
                    result_call: None,
                }))
            });
        Ok(items()
            .skip(offset)
            .map(|item| item.map_err(Into::into))
            .chain(tail))
    }
}

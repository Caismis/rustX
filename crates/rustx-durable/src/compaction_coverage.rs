//! Validate and bind a Compaction Summary to the captured prefix it covers.

mod sources;
pub use sources::SummarySources;
use std::cmp::Ordering;

use rustx_types::context::checkpoint::SummaryGenerationRef;
use rustx_types::context::coverage::PrefixCoverage;
use rustx_types::context::error::{ContextError, ContextErrorKind};
use rustx_types::context::resources::ResourceReadCut;
use rustx_types::model::input::ModelInputMessage;
use rustx_types::model::projected::{
    CanonicalMessageRef, CheckpointSourceRef, DerivedModelMessage, ProjectedMessage,
    SemanticTransformation,
};
use rustx_types::model::selected_input::SelectedModelInput;
use rustx_types::runtime::identity::ConversationId;

/// Process-local generation proof. It is never deserialized from a checkpoint
/// or accepted from an external caller; a native generator seals it only from
/// an accepted complete `ChunkPlan` witness and its exact source/output values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPrefixCoverage {
    record: PrefixCoverage,
    summary_digest: String,
    generation: Option<SummaryGenerationRef>,
    current_reduction: Option<CheckpointSourceRef>,
}

impl VerifiedPrefixCoverage {
    /// Bind an accepted generation's record to its frozen source and exact Summary.
    /// The SQLite commit independently authenticates both against its durable cut.
    pub fn seal(
        record: PrefixCoverage,
        input: &SelectedModelInput,
        predecessor: Option<(&CheckpointSourceRef, Option<&PrefixCoverage>)>,
        summary: &DerivedModelMessage,
        generation: Option<&SummaryGenerationRef>,
        allow_current_reduction: bool,
    ) -> Result<Self, ContextError> {
        let cut = &record.capture_cut;
        let count = record.captured_prefix_items as usize;
        if capture_digest(cut, input, count)? != record.capture_digest
            || generation.is_some_and(|generation| {
                generation.conversation_id != cut.conversation_id
                    || generation.through_journal <= cut.journal.0
                    || generation.call_id.as_str().is_empty()
            })
        {
            return Err(ContextError::new(
                ContextErrorKind::MalformedHistory,
                "completed Summary witness disagrees with its frozen capture or generation",
            ));
        }
        validate_summary_sources(
            &cut.conversation_id,
            input,
            count,
            predecessor.map(|(source, _)| source),
            summary,
        )?;
        let current_reduction = predecessor
            .filter(|(_, prior)| {
                allow_current_reduction
                    && count == 1
                    && prior.is_some()
                    && matches!(input.first(), Some(ModelInputMessage::Derived(message))
                        if message.transformations.contains(&SemanticTransformation::Summary))
            })
            .map(|(source, _)| source.clone());
        Ok(Self {
            record,
            summary_digest: summary_digest(summary, generation)?,
            generation: generation.cloned(),
            current_reduction,
        })
    }

    /// Interpret a sealed current-owner reduction only at its exact Head.
    /// Serialized coverage alone can never authorize an equal-coverage rewrite.
    pub(crate) fn retained_offset(
        &self,
        head: Option<(&CheckpointSourceRef, Option<&PrefixCoverage>)>,
    ) -> Option<usize> {
        self.record.retained_offset(head).or_else(|| {
            (self.current_reduction.as_ref() == head.map(|(source, _)| source)
                && self.current_reduction.is_some()
                && self.record.compare_to_head(head) == Some(Ordering::Equal))
            .then_some(1)
        })
    }

    /// The bounded durable record described by this process-local proof.
    #[must_use]
    pub const fn record(&self) -> &PrefixCoverage {
        &self.record
    }

    /// Check the exact record, generated Summary and Call admitted at commit.
    pub fn authorizes(
        &self,
        record: &PrefixCoverage,
        summary: &DerivedModelMessage,
        generation: Option<&SummaryGenerationRef>,
    ) -> bool {
        &self.record == record
            && self.generation.as_ref() == generation
            && summary_digest(summary, generation).is_ok_and(|digest| digest == self.summary_digest)
    }
}

fn summary_digest(
    summary: &DerivedModelMessage,
    generation: Option<&SummaryGenerationRef>,
) -> Result<String, ContextError> {
    let mut hash = rustx_types::model::projected::DigestWriter::default();
    serde_json::to_writer(&mut hash, &("rustx-summary-output-v1", summary, generation))
        .map_err(|_| ContextError::new(ContextErrorKind::Internal, "summary digest failed"))?;
    Ok(format!("{:x}", hash.finish().1))
}

fn validate_summary_sources(
    scope: &ConversationId,
    input: &SelectedModelInput,
    count: usize,
    predecessor: Option<&CheckpointSourceRef>,
    summary: &DerivedModelMessage,
) -> Result<(), ContextError> {
    let invalid = || {
        ContextError::new(
            ContextErrorKind::MalformedHistory,
            "generated Summary does not name its complete captured prefix sources",
        )
    };
    if !matches!(
        &summary.message,
        ProjectedMessage::User {
            source: rustx_types::message::types::UserSource::Runtime,
            kind: rustx_types::model::projected::ProjectedUserKind::CompactionContext,
            ..
        }
    ) || summary.transformations != [SemanticTransformation::Summary]
        || count > input.len()
    {
        return Err(invalid());
    }
    let failure = |e: std::io::Error| ContextError::new(ContextErrorKind::Internal, e.to_string());
    let index = SummarySources::new().map_err(failure)?;
    let insertion = |error: std::io::Error| {
        if error.kind() == std::io::ErrorKind::InvalidData {
            invalid()
        } else {
            failure(error)
        }
    };
    let original = |source: &CanonicalMessageRef| {
        if source.conversation_id != *scope {
            return Err(invalid());
        }
        index.original(source).map_err(insertion)
    };
    let checkpoint = |source: &CheckpointSourceRef| {
        if source.conversation_id != *scope {
            return Err(invalid());
        }
        index.parent(source).map_err(insertion)
    };
    for message in input.try_shared_iter().take(count) {
        let message = message
            .map_err(|error| ContextError::new(ContextErrorKind::Internal, error.to_string()))?;
        match message.as_ref() {
            ModelInputMessage::Canonical(message) => {
                original(&CanonicalMessageRef::of(scope, message))?;
            }
            ModelInputMessage::Derived(derived)
                if derived
                    .transformations
                    .contains(&SemanticTransformation::Summary) =>
            {
                checkpoint(predecessor.ok_or_else(invalid)?)?;
            }
            ModelInputMessage::Derived(derived) => {
                for source in derived.sources.try_iter() {
                    original(&source.map_err(failure)?)?;
                }
                for source in derived.checkpoint_sources.try_iter() {
                    checkpoint(&source.map_err(failure)?)?;
                }
            }
            ModelInputMessage::RequestOnly(_) => return Err(invalid()),
        }
    }
    if !index.matches(summary).map_err(failure)? {
        return Err(invalid());
    }
    Ok(())
}

/// Hash the typed original projection occurrences and capture cut without
/// materializing encoded source copies. The same value binds a completed
/// chunk witness to the exact prefix that the Store can independently read.
pub fn capture_digest(
    cut: &ResourceReadCut,
    input: &SelectedModelInput,
    count: usize,
) -> Result<String, ContextError> {
    if count == 0 || count > input.len() || u32::try_from(count).is_err() {
        return Err(ContextError::new(
            ContextErrorKind::CannotFit,
            "invalid captured prefix count",
        ));
    }
    let prefix = input.range(0..count);
    let mut hash = rustx_types::model::projected::DigestWriter::default();
    serde_json::to_writer(&mut hash, &("rustx-compaction-prefix-v1", cut, prefix))
        .map_err(|_| ContextError::new(ContextErrorKind::Internal, "capture digest failed"))?;
    Ok(format!("{:x}", hash.finish().1))
}

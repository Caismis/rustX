use super::{checkpoint, snapshot, trace};
use shared_snapshot::SharedSnapshot;
use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::Notify;

use crate::observation::failure::RuntimeClientAttemptFailure;

use crate::events::types::{AttemptFailure, RuntimeEvent};
use crate::message::types::{ContentBlockIndex, MessageBlock};
use crate::model::session::{AttemptModelView, SessionModelView};
use crate::observation::capability_source::CapabilityView;
use crate::observation::head::RuntimeClientCompactionView;
use crate::observation::status::AgentStatusView;
use crate::observation::tool::{ForegroundToolExecution, ForegroundToolState};
use crate::publication::{PublicationFrame, PublicationPayload};
use crate::runtime::identity::{AttemptId, ConversationId, MessageId, ToolCallId};
use crate::runtime::inbound::InboundItem;
use crate::runtime::observation::ConversationObservation;
use crate::runtime::types::ApprovalMode;
use crate::runtime_client::event::RuntimeClientOutcome;
use crate::runtime_client::snapshot::{
    AGENT_STATUS_WINDOW, InFlightAssistantMessage, InFlightBlock, InboundDiagnostics,
    InboundDrainView, InboundItemView, RuntimeClientAttempt, RuntimeClientAttemptPhase,
    RuntimeClientContextView, RuntimeClientJob, RuntimeClientSnapshot,
};
use crate::runtime_client::types::{RuntimeClientCursor, RuntimeClientError};
use crate::tools::background::BackgroundExecutionSnapshot;
use crate::tools::types::{ToolExecutionResult, ToolExecutionStatus};

mod canonical;
mod checkpoint_seed;
mod fold;
mod in_flight;
mod journal;
mod lifecycle;
mod observe;
mod publication;
mod read;
mod read_domains;
#[cfg(feature = "issue-387-profile")]
mod retention_profile;
mod subscription;
pub(crate) mod views;

use in_flight::{
    append_inline_prefix, arguments_of, block_index_of, bounded_diagnostic, bounded_outcome,
    deferred_live_block, foreground_slot_for_event, inline_block_bytes, inline_prefix,
    push_in_flight_block, retain_tool_execution, update_stored_tool_slots,
};
use views::{
    activity_view, admit_status, agent_view, background_view, client_failure, inbound_item_view,
    upsert_background, upsert_interaction, upsert_subagent,
};

struct Subscriber {
    id: u64,
    consumed: RuntimeClientCursor,
    notify: Arc<Notify>,
}

pub(crate) enum SubscriberPoll {
    Preparing(Arc<CheckpointSeed>),
    View(Arc<CheckpointSeed>),
    Pending,
    Closed,
    Unavailable { message: String },
    Exhausted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ForegroundSettlement {
    Applied,
    AlreadySettled,
    Missing,
}

type DomainSources = imbl::OrdMap<&'static str, Arc<super::domain::DomainSource>>;
type ContentMetadata = imbl::OrdMap<
    (&'static str, String, u32, &'static str),
    Arc<crate::observation::content::ContentRef>,
>;

#[derive(Default)]
struct ObservationSourceState {
    source_unavailable: bool,
    source_layout_failure: bool,
    journal_failure: bool,
}

#[derive(Default)]
struct NativePublicationState {
    installing_native_batch: bool,
    attempt_receipt_through: u64,
    attempt_receipt_required: u64,
}

fn merge_source_frontiers(
    sources: &imbl::OrdMap<String, crate::observation::cut::CollectionFrontier>,
    output: &mut Vec<crate::observation::cut::CollectionFrontier>,
) {
    let overlay = |target: &mut crate::observation::cut::CollectionFrontier,
                   source: &crate::observation::cut::CollectionFrontier| {
        target.total = source.total;
        target.next_offset = if target.loaded < source.loaded {
            Some(0)
        } else {
            source.next_offset
        };
    };
    if sources.is_empty() {
        return;
    }
    if sources.len() == 1 {
        let source = sources.values().next().expect("one source frontier");
        if let Some(target) = output
            .iter_mut()
            .find(|value| value.domain == source.domain)
        {
            overlay(target, source);
        } else {
            output.push(source.clone());
        }
        return;
    }
    let mut positions: HashMap<&str, Option<usize>> = sources
        .values()
        .map(|source| (source.domain.as_str(), None))
        .collect();
    for (index, frontier) in output.iter().enumerate() {
        if let Some(position) = positions.get_mut(frontier.domain.as_str()) {
            position.get_or_insert(index);
        }
    }
    for source in sources.values() {
        let position = positions
            .get_mut(source.domain.as_str())
            .expect("indexed source frontier");
        if let Some(index) = position {
            overlay(&mut output[*index], source);
        } else {
            *position = Some(output.len());
            output.push(source.clone());
        }
    }
}

#[derive(Default)]
struct PublicationBatch {
    staging: bool,
    changed: bool,
}

pub(crate) struct RuntimeClientProjection {
    activation_id: Option<crate::runtime::identity::SubagentId>,
    batch: PublicationBatch,
    published_seed: Option<Arc<CheckpointSeed>>,

    seen_activations: std::collections::HashSet<crate::runtime::identity::SubagentId>,
    journal_through: u64,
    native_canonical_highwater: u64,
    canonical_observed_through: u64,
    publication_state: NativePublicationState,
    read_through: u64,
    source_cut: Option<crate::durable::observation::ObservationReadCut>,
    transcript_head: crate::observation::transcript::PreparedTranscriptHead,
    foreground_content: Vec<ForegroundResultContent>,
    #[cfg(test)]
    prepared_messages: std::collections::BTreeMap<
        MessageId,
        (
            crate::durable::observation::MessageHeader,
            Option<crate::conversation::SurfaceRevision>,
        ),
    >,
    bootstrap_transcript_through: u64,
    publication_start: Option<crate::publication::PublicationStreamStart>,
    content_metadata: ContentMetadata,
    prepared_publication_content: Vec<super::checkpoint::PreparedPublicationContent>,
    #[cfg(test)]
    prepared_terminals: std::collections::BTreeMap<AttemptId, crate::durable::TranscriptCursor>,
    #[cfg(test)]
    prepared_pending: Option<Vec<InboundItemView>>,
    canonical_foreground: Option<crate::observation::cut::CanonicalForegroundReadCut>,
    native_tool_occurrences: std::collections::BTreeMap<
        ToolCallId,
        crate::observation::tool::RuntimeClientToolOccurrence,
    >,
    live_revision: u64,
    live_block_total: u64,
    live_tool_total: u64,
    live_block_ordinal: Option<u64>,
    live_tool_ordinal: Option<u64>,
    pending_epoch_wait: Option<u64>,
    pending_mutation_revision: u64,
    pending_observed_through: u64,
    source_state: ObservationSourceState,
    prepared_outcomes: std::collections::BTreeMap<
        u64,
        (
            bool,
            Option<crate::observation::tool::JournalFieldRef>,
            bool,
            Option<crate::observation::tool::JournalFieldRef>,
        ),
    >,
    prepared_journal: std::collections::BTreeMap<
        u64,
        (
            Option<RuntimeClientAttemptFailure>,
            Option<crate::observation::tool::JournalFieldRef>,
        ),
    >,
    live_frontiers: imbl::OrdMap<
        (
            crate::runtime::identity::PublicationStreamId,
            ContentBlockIndex,
            &'static str,
            &'static str,
        ),
        crate::observation::content::ContentRef,
    >,
    read_domains_dirty: bool,
    read_domains_requested: bool,
    read_failure: Option<String>,
    read_revision: u64,
    latest_read_revision: Arc<std::sync::atomic::AtomicU64>,
    domain_sources: DomainSources,

    source_frontiers: imbl::OrdMap<String, crate::observation::cut::CollectionFrontier>,
    collection_cuts: crate::observation::metadata::MetadataFragment<
        crate::observation::metadata::ReadCutMap<
            crate::runtime::identity::ObservationCollectionCut,
        >,
    >,
    pending_heads: std::collections::BTreeMap<
        String,
        Vec<crate::observation::interaction::RuntimeClientInteractionHeader>,
    >,
    collection_ordinal: Option<u64>,
    tool_occurrence: Option<crate::events::types::ToolObservationOccurrence>,
    domain_revisions: crate::observation::metadata::MetadataFragment<
        crate::observation::metadata::ReadCutMap<u64>,
    >,
    cursor: RuntimeClientCursor,
    exhausted: bool,
    snapshot: SharedSnapshot,
    capability_head: crate::observation::capability_source::PreparedCapabilityHead,
    trace_head: super::checkpoint::PreparedTraceHead,
    subscribers: Vec<Subscriber>,
    next_subscriber_id: u64,
    #[cfg(test)]
    probe: Option<crate::runtime_client::test_sync::ProjectionProbe>,
}

fn canonical_locator_position(
    locator: &crate::observation::content::CanonicalContentLocator,
) -> u64 {
    use crate::observation::content::CanonicalContentLocator;
    match locator {
        CanonicalContentLocator::ByLedgerPosition { position } => *position,
        CanonicalContentLocator::ByMessageId { .. }
        | CanonicalContentLocator::ByWorkflowDelivery { .. } => u64::MAX,
    }
}

fn canonical_header_position(header: &crate::durable::observation::MessageHeader) -> Option<u64> {
    header.ledger_position
}

pub(crate) struct PreparedDurableToolReading {
    pub occurrence: crate::observation::tool::RuntimeClientToolOccurrence,
    pub content: Vec<crate::observation::cut::ContentBinding>,
    pub collections: Vec<crate::observation::cut::CollectionFrontier>,
}

#[derive(Clone)]
struct ForegroundResultContent {
    occurrence: crate::observation::tool::RuntimeClientToolOccurrence,
    metadata: crate::observation::content::ContentRef,
    content: Vec<crate::observation::cut::ContentBinding>,
    frontier: crate::observation::cut::CollectionFrontier,
}

#[derive(Clone)]
pub(crate) struct CheckpointSeed {
    frozen_head: std::sync::OnceLock<
        futures_util::future::Shared<futures_util::future::BoxFuture<'static, ()>>,
    >,
    display:
        std::sync::OnceLock<Result<Arc<checkpoint::RuntimeClientCheckpoint>, RuntimeClientError>>,
    prepared: prepared_capture::PreparedCaptures,
    attempt_bindings: prepared_capture::PreparedAttemptBindings,
    prepared_attempt: prepared_attempt::PreparedAttemptItems,
    metadata_frontiers: prepared_capture::MetadataFrontiers,
    metadata_arrays: super::checkpoint::metadata_fragment::MetadataArrays,
    read_domains: Option<ReadDomainCut>,
    snapshot: SharedSnapshot,
    capability_head: crate::observation::capability_source::PreparedCapabilityHead,
    domain_sources: DomainSources,
    trace_head: super::checkpoint::PreparedTraceHead,
    cursor: RuntimeClientCursor,
    read_cut: crate::observation::cut::ViewSources,
    exhausted: bool,
    journal_failure: bool,
    source_pending: bool,
    source_cut: Option<crate::durable::observation::ObservationReadCut>,
    transcript_head: crate::observation::transcript::PreparedTranscriptHead,
    foreground_content: Vec<ForegroundResultContent>,
    source_frontiers: imbl::OrdMap<String, crate::observation::cut::CollectionFrontier>,

    content_metadata: ContentMetadata,
    publication_start: Option<crate::publication::PublicationStreamStart>,
    live_frontiers: imbl::OrdMap<
        (
            crate::runtime::identity::PublicationStreamId,
            ContentBlockIndex,
            &'static str,
            &'static str,
        ),
        crate::observation::content::ContentRef,
    >,
    live_revision: u64,
    live_block_total: u64,
    live_tool_total: u64,
    canonical_foreground: Option<crate::observation::cut::CanonicalForegroundReadCut>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReadDomainCut {
    revision: u64,
    through: u64,
    source_cut: Option<crate::durable::observation::ObservationReadCut>,
}

#[derive(Clone, Debug)]
pub(crate) struct ReadSupersession(Arc<std::sync::atomic::AtomicU64>);

impl ReadSupersession {
    pub(crate) fn retires(&self, cut: &ReadDomainCut) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire) != cut.revision
    }
}

fn deferred_result_content(result: &ToolExecutionResult) -> ToolExecutionResult {
    ToolExecutionResult {
        workflow: None,
        status: result.status.clone(),
        content: Vec::new(),
        duration_ms: result.duration_ms,
        exit_code: result.exit_code,
        artifacts: Vec::new(),
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        truncation: result.truncation.clone(),
        managed_output: None,
    }
}

fn deferred_foreground_tool(
    tool: &ForegroundToolExecution,
    source: Option<&ForegroundResultContent>,
) -> ForegroundToolExecution {
    let result = |result: &ToolExecutionResult| {
        if source.is_some() {
            deferred_result_content(result)
        } else {
            result.clone()
        }
    };
    ForegroundToolExecution {
        code_mode: tool.code_mode.clone(),
        occurrence: tool.occurrence.clone(),
        message_id: tool.message_id.clone(),
        block_index: tool.block_index,
        call_id: tool.call_id.clone(),
        metadata_ref: tool.metadata_ref.clone(),
        assembly_complete: tool.assembly_complete,
        result_source: tool.result_source.clone(),
        result_metadata_ref: source
            .map(|source| source.metadata.clone())
            .or_else(|| tool.result_metadata_ref.clone()),
        committed_result: tool.committed_result.as_ref().map(result),
        committed_result_deferred: if source.is_some() {
            tool.committed_result.is_some()
        } else {
            tool.committed_result_deferred
        },
        tool_id: tool.tool_id.clone(),
        name: tool.name.clone(),
        state: match &tool.state {
            ForegroundToolState::Assembled { .. } => ForegroundToolState::Assembled {
                arguments: String::new(),
            },
            ForegroundToolState::Running { progress, .. } => ForegroundToolState::Running {
                arguments: String::new(),
                progress: progress.clone(),
            },
            ForegroundToolState::Settled {
                result: settled, ..
            } => ForegroundToolState::Settled {
                arguments: String::new(),
                result: result(settled),
            },
        },
    }
}

#[derive(Clone)]
pub(crate) struct ReadDomainValues {
    pub(crate) projection_head: Option<crate::observation::head::RuntimeClientProjectionHeadView>,
    pub(crate) transcript: crate::observation::transcript::RuntimeClientTranscriptPage,
    pub(crate) transcript_rows: crate::observation::transcript::PreparedTranscriptHead,
    pub(crate) occupancy: Option<crate::observation::occupancy::RuntimeClientContextOccupancy>,
    pub(crate) trace: Option<crate::observation::trace::TracePage>,
    pub(crate) trace_total: u64,
}

type ReadDomains = Result<ReadDomainValues, crate::durable::ConversationStoreError>;
pub(crate) type LiveReadDomains = Result<ReadDomainValues, LiveReadError>;

#[derive(Debug)]
pub(crate) enum LiveReadError {
    AwaitPending(u64),
    Store(crate::durable::ConversationStoreError),
}

#[cfg(test)]
pub(crate) struct SnapshotCandidate {
    pub(crate) snapshot: RuntimeClientSnapshot,
    pub(crate) cursor: RuntimeClientCursor,
    pub(crate) trace_through: u64,
    pub(crate) read_cut: ReadDomainCut,
}

#[derive(Debug, Clone, Copy)]
enum TextKind {
    Text,
    Reasoning,
    Refusal,
}

#[cfg(test)]
mod tests;

mod attempt_view;

mod canonical_tools;

mod prepared_attempt;

mod prepared_capture;

mod shared_attempt;

pub(crate) mod shared_snapshot;

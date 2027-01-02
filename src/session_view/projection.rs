use super::{checkpoint, snapshot, trace};
use shared_snapshot::SharedSnapshot;
use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::Notify;

use crate::observation::failure::ViewAttemptFailure;

use crate::model::session::SessionModelView;
#[cfg(all(test, target_os = "linux"))]
use crate::observation::capability_source::CapabilityView;
use crate::observation::head::ViewCompaction;
use crate::observation::status::AgentStatusView;
use crate::observation::tool::{ForegroundToolExecution, ForegroundToolState};
use crate::runtime::identity::{AttemptId, ConversationId, MessageId, ToolCallId};
use crate::runtime::inbound::InboundItem;
use crate::runtime::observation::ConversationObservation;
use crate::session_view::event::ViewOutcome;
use crate::session_view::snapshot::{
    AGENT_STATUS_WINDOW, InFlightAssistantMessage, InFlightBlock, InboundDiagnostics,
    InboundDrainView, InboundItemView, ViewAttempt, ViewAttemptPhase, ViewContext, ViewJob,
    ViewSnapshot,
};
use crate::session_view::types::{ViewCursor, ViewError};
use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode;
use rustx_events::types::{AttemptFailure, RuntimeEvent};
use rustx_session::stream::{PublicationFrame, PublicationPayload};
use rustx_transcript::message::types::{ContentBlockIndex, MessageBlock};
use rustx_transcript::tools::background::BackgroundExecutionSnapshot;
use rustx_transcript::tools::types::{ToolExecutionResult, ToolExecutionStatus};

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
    arguments_of, bounded_diagnostic, bounded_outcome, deferred_live_block,
    foreground_slot_for_event, inline_block_bytes, inline_prefix, update_stored_tool_slots,
};
use views::{
    activity_view, admit_status, agent_view, background_view, client_failure, inbound_item_view,
    upsert_background, upsert_interaction, upsert_subagent,
};

struct Subscriber {
    id: u64,
    consumed: ViewCursor,
    coalescing: bool,
    notify: Arc<Notify>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Delivery {
    Native,
    Display,
    BeforeDeadline,
}

pub(crate) const SEED_RING_CAPACITY: usize = 16;

pub(crate) struct EncodedDeltaEntry {
    pub(crate) delta: Arc<super::delta::ViewDelta>,
    pub(crate) encoded: Arc<str>,
}

type EncodedDeltaCache =
    Arc<std::sync::Mutex<Vec<(ViewCursor, Option<Arc<EncodedDeltaEntry>>)>>>;

#[derive(Clone, Copy, Debug)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct SnapshotSameOwners {
    pub(crate) effective_plugins: bool,
    pub(crate) workflows: bool,
    pub(crate) durability_failure: bool,
    pub(crate) messages: bool,
    pub(crate) message_descriptors: bool,
    pub(crate) transcript_model_recovery: bool,
    pub(crate) transcript_content: bool,
    pub(crate) transcript_collections: bool,
    pub(crate) transcript_deferred_entries: bool,
    pub(crate) transcript_statistics: bool,
    pub(crate) transcript_entries: bool,
    pub(crate) trace_records: bool,
    pub(crate) trace_updates_page: bool,
    pub(crate) trace_updates: bool,
    pub(crate) attempt: bool,
    pub(crate) attempt_in_flight: bool,
    pub(crate) attempt_foreground: bool,
    pub(crate) attempt_model: bool,
    pub(crate) attempt_execution_settings: bool,
    pub(crate) inbound: bool,
    pub(crate) pending_interactions: bool,
    pub(crate) jobs: bool,
    pub(crate) agents: bool,
    pub(crate) statuses: bool,
    pub(crate) context: bool,
    pub(crate) capabilities: bool,
    pub(crate) resources: bool,
    pub(crate) model: bool,
    pub(crate) todos: bool,
    pub(crate) goal: bool,
    pub(crate) domain_revisions: bool,
    pub(crate) collection_cuts: bool,
}

pub(crate) enum SubscriberPoll {
    Preparing(Arc<CheckpointSeed>),
    Deliver {
        base: Option<Arc<CheckpointSeed>>,
        target: Arc<CheckpointSeed>,
    },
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
    Arc<rustx_observation::content::ContentRef>,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadDemand {
    Current,
    Dirty,
    Requested,
}

impl ReadDemand {
    fn invalidate(&mut self) {
        if *self == Self::Current {
            *self = Self::Dirty;
        }
    }
}

pub(crate) struct LiveProjection {
    activation_id: Option<crate::runtime::identity::SubagentId>,
    batch: PublicationBatch,
    published_seed: Option<Arc<CheckpointSeed>>,
    seed_ring: std::collections::VecDeque<Arc<CheckpointSeed>>,

    seen_activations: std::collections::HashSet<crate::runtime::identity::SubagentId>,
    journal_through: u64,
    native_canonical_highwater: u64,
    canonical_observed_through: u64,
    message_gap: bool,
    publication_state: NativePublicationState,
    read_through: u64,
    source_cut: Option<rustx_session::observation::ObservationReadCut>,
    transcript_head: crate::observation::transcript::PreparedTranscriptHead,
    foreground_content: Vec<ForegroundResultContent>,
    #[cfg(test)]
    prepared_messages: std::collections::BTreeMap<
        MessageId,
        (
            rustx_session::observation::MessageHeader,
            Option<rustx_session::working_set::SurfaceRevision>,
        ),
    >,
    bootstrap_transcript_through: u64,
    publication_start: Option<rustx_session::stream::PublicationStreamStart>,
    content_metadata: ContentMetadata,
    #[cfg(test)]
    prepared_terminals: std::collections::BTreeMap<
        AttemptId,
        rustx_transcript::durable::canonical::TranscriptCursor,
    >,
    #[cfg(test)]
    prepared_pending: Option<Vec<InboundItemView>>,
    canonical_foreground: Option<crate::observation::cut::CanonicalForegroundReadCut>,
    native_tool_occurrences:
        std::collections::BTreeMap<ToolCallId, crate::observation::tool::ViewToolOccurrence>,
    live: Option<publication::LiveFrame>,
    published_output: Option<publication::PublishedOutput>,
    visible_blocks: Vec<ContentBlockIndex>,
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
    prepared_failures: std::collections::BTreeMap<u64, ViewAttemptFailure>,
    read_demand: ReadDemand,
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
        Vec<crate::observation::interaction::ViewInteractionHeader>,
    >,
    collection_ordinal: Option<u64>,
    tool_occurrence: Option<rustx_events::types::ToolObservationOccurrence>,
    domain_revisions: crate::observation::metadata::MetadataFragment<
        crate::observation::metadata::ReadCutMap<u64>,
    >,
    cursor: ViewCursor,
    exhausted: bool,
    snapshot: SharedSnapshot,

    trace_head: super::checkpoint::PreparedTraceHead,
    subscribers: Vec<Subscriber>,
    next_subscriber_id: u64,
    #[cfg(test)]
    probe: Option<crate::session_view::test_sync::ProjectionProbe>,
}

fn canonical_locator_position(
    locator: &rustx_observation::content::CanonicalContentLocator,
) -> u64 {
    use rustx_observation::content::CanonicalContentLocator;
    match locator {
        CanonicalContentLocator::ByLedgerPosition { position } => *position,
        CanonicalContentLocator::ByMessageId { .. }
        | CanonicalContentLocator::ByWorkflowDelivery { .. } => u64::MAX,
    }
}

pub(crate) struct PreparedDurableToolReading {
    pub occurrence: crate::observation::tool::ViewToolOccurrence,
    pub content: Vec<crate::observation::cut::ContentBinding>,
    pub collections: Vec<crate::observation::cut::CollectionFrontier>,
}

#[derive(Clone)]
struct ForegroundResultContent {
    occurrence: crate::observation::tool::ViewToolOccurrence,
    metadata: rustx_observation::content::ContentRef,
    content: Vec<crate::observation::cut::ContentBinding>,
    frontier: crate::observation::cut::CollectionFrontier,
}

#[derive(Clone)]
pub(crate) struct CheckpointSeed {
    preview: std::sync::OnceLock<Arc<rustx_session::presentation::MountedView>>,
    frozen_head: std::sync::OnceLock<
        futures_util::future::Shared<futures_util::future::BoxFuture<'static, ()>>,
    >,
    display: std::sync::OnceLock<Result<(Arc<checkpoint::ViewCheckpoint>, bool), ViewError>>,
    encoded_view: std::sync::OnceLock<Result<Arc<str>, ViewError>>,
    encoded_deltas: EncodedDeltaCache,
    prepared: prepared_capture::PreparedCaptures,
    attempt_bindings: prepared_capture::PreparedAttemptBindings,
    prepared_attempt: prepared_attempt::PreparedAttemptItems,
    metadata_frontiers: prepared_capture::MetadataFrontiers,
    metadata_arrays: super::checkpoint::metadata_fragment::MetadataArrays,
    read_domains: Option<ReadDomainCut>,
    snapshot: SharedSnapshot,

    domain_sources: DomainSources,
    trace_head: super::checkpoint::PreparedTraceHead,
    cursor: ViewCursor,
    read_cut: crate::observation::cut::ViewSources,
    exhausted: bool,
    journal_failure: bool,
    source_pending: bool,
    source_cut: Option<rustx_session::observation::ObservationReadCut>,
    transcript_head: crate::observation::transcript::PreparedTranscriptHead,
    foreground_content: Vec<ForegroundResultContent>,
    source_frontiers: imbl::OrdMap<String, crate::observation::cut::CollectionFrontier>,

    content_metadata: ContentMetadata,
    publication_start: Option<rustx_session::stream::PublicationStreamStart>,
    live_frontiers: imbl::OrdMap<
        (
            crate::runtime::identity::PublicationStreamId,
            ContentBlockIndex,
            &'static str,
            &'static str,
        ),
        rustx_observation::content::ContentRef,
    >,
    live_revision: u64,
    live_block_total: u64,
    live_tool_total: u64,
    canonical_foreground: Option<crate::observation::cut::CanonicalForegroundReadCut>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReadDomainCut {
    message_gap: bool,
    revision: u64,
    through: u64,
    source_cut: Option<rustx_session::observation::ObservationReadCut>,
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
    pub(crate) messages: Option<read::MessageWindow>,
    pub(crate) projection_head: Option<crate::observation::head::LiveProjectionHeadView>,
    pub(crate) transcript: crate::observation::transcript::ViewTranscriptPage,
    pub(crate) transcript_rows: crate::observation::transcript::PreparedTranscriptHead,
    pub(crate) occupancy: Option<crate::observation::occupancy::ViewContextOccupancy>,
    pub(crate) trace: Option<crate::observation::trace::TracePage>,
    pub(crate) trace_total: u64,
}

type ReadDomains = Result<ReadDomainValues, rustx_session::StoreError>;
pub(crate) type LiveReadDomains = Result<ReadDomainValues, LiveReadError>;

#[derive(Debug)]
pub(crate) enum LiveReadError {
    AwaitPending(u64),
    Store(rustx_session::StoreError),
}

#[cfg(test)]
pub(crate) struct SnapshotCandidate {
    pub(crate) snapshot: ViewSnapshot,
    pub(crate) cursor: ViewCursor,
    pub(crate) trace_through: u64,
    pub(crate) read_cut: ReadDomainCut,
}

#[cfg(test)]
mod tests;

mod attempt_view;

mod canonical_tools;

mod prepared_attempt;

mod prepared_capture;

mod shared_attempt;

pub(crate) mod shared_snapshot;

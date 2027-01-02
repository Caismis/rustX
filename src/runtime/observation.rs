//! The runtime-owned semantic observation contract (Issue #61).
//!
//! This module owns the vocabulary and the handoff state through which the
//! conversation runtime publishes every semantically meaningful transition
//! of one conversation:
//!
//! ```text
//! SessionDriver semantic facts
//!         |
//!         v
//! ConversationObservation (this module, runtime-owned shapes only)
//!         |
//!         v
//! session view adapter translates
//!         |
//!         v
//! LiveProjection (snapshot / cursor / replay / subscribers)
//! ```
//!
//! Native pending/settled interactions are live process-owned observations;
//! canonical messages, publication frames and journal facts retain their existing
//! native authorities. This vocabulary carries finite source receipts and cheap
//! immutable source handles to the session view adapter.
//!
//! # Publication and worker ownership
//!
//! Source owners publish complete finite receipts through the installed CPU-only
//! sink. It captures a transition under the projection lock, encodes its frozen
//! candidate after unlocking, and installs its cursor before releasing the native
//! observation. Producers do no source reads or large serialization in that sink.
//!
//! [`PendingObservations`] is the worker rendezvous for committed journal events,
//! finite pending-head replacement and disposable activity. Native J progress is
//! retained as scalar frontiers; the worker reads bounded pages from the existing
//! journal index. It does not retain every journal body in a FIFO. Native owner
//! receipts establish source cuts; acquiring a projection lock does not itself
//! drain or advance them.
//!
//! Disposable subagent activity and foreground tool progress use latest-value
//! slots keyed by native identities or exact numeric tool occurrences. Reliable
//! lifecycle publication retires the corresponding older disposable slot. These
//! observations never determine execution settlement.
//!
//! Ancillary Session activity and opening-preview publishers receive a finite
//! aggregate watch derived from canonical receipts. They hold no body queue or
//! independent history authority. Closing the rendezvous ends its worker; the
//! execution lifetime remains owned by the native runtime.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::runtime::identity::AttemptId;
use crate::runtime::identity::SubagentId;
use crate::runtime::identity::{ToolCallId, ToolId};
#[cfg(test)]
use crate::runtime::inbound::InboundItem;
use crate::runtime::subagent::SubagentSnapshot;
use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode;
use rustx_events::runtime::interaction::InteractionRef;
use rustx_events::types::RuntimeEvent;
use rustx_events::types::RuntimeEventEnvelope;
use rustx_session::stream::{PublicationFrame, PublicationStreamStart};
use rustx_transcript::durable::canonical::TranscriptCursor;
#[cfg(test)]
use rustx_transcript::message::types::MessageBlock;
use rustx_transcript::tools::background::BackgroundExecutionSnapshot;
use rustx_transcript::tools::types::ToolProgress;

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub(crate) enum ConversationObservation {
    ObservationBatch(Vec<ConversationObservation>),
    CollectionProof {
        owner: &'static str,
        cut: crate::runtime::identity::ObservationCollectionCut,
        ordinal: Option<u64>,
        observation: Box<ConversationObservation>,
    },
    ToolOccurrenceProof {
        occurrence: rustx_events::types::ToolObservationOccurrence,
        observation: Box<ConversationObservation>,
    },
    JournalBatch {
        through: Option<u64>,
        observations: Vec<ConversationObservation>,
    },
    Published {
        journal_sequence: u64,
        observation: Box<ConversationObservation>,
    },
    Workflow(Vec<crate::observation::workflow_source::WorkflowReadSource>),
    GoalChanged(rustx_observation::goal::ViewGoal),
    JournalFact(rustx_session::observation::ObservationEventWitness),
    JournalSourceReady,
    #[cfg(test)]
    Event {
        attempt_id: AttemptId,
        event: RuntimeEvent,
    },
    #[cfg(test)]
    ManualCompactionEvent {
        request_id: Option<crate::runtime::identity::ManualCompactionRequestId>,
        event: RuntimeEvent,
    },
    CanonicalCommitted {
        attempt_id: Option<AttemptId>,
        batch: Arc<rustx_session::CanonicalObservationBatch>,
    },
    PublicationDiscarded {
        start: PublicationStreamStart,
    },
    #[cfg(test)]
    Committed {
        attempt_id: Option<AttemptId>,
        block: MessageBlock,
        transcript_cursor: Option<TranscriptCursor>,
    },
    Status(crate::observation::status::AgentStatusView),
    PublicationOpened {
        attempt_id: AttemptId,
        start: PublicationStreamStart,
    },
    #[cfg(test)]
    Publication {
        attempt_id: AttemptId,
        frame: PublicationFrame,
    },
    PendingReceipt(Arc<rustx_session::PendingObservationReceipt>),
    #[cfg(test)]
    InboundEnqueued(InboundItem),
    #[cfg(test)]
    InboundDrained(rustx_session::PendingBatch),
    #[cfg(test)]
    PendingInboundChanged(Vec<InboundItem>),
    Background(BackgroundExecutionSnapshot),
    ToolProgress {
        #[allow(dead_code)]
        attempt_id: AttemptId,
        tool_call_id: ToolCallId,
        #[allow(dead_code)]
        tool_id: ToolId,
        progress: ToolProgress,
    },
    SubagentLifecycle {
        agent: Option<Box<crate::runtime::subagent::AgentSnapshot>>,
        snapshot: SubagentSnapshot,
    },
    SubagentActivity(SubagentSnapshot),
    Capability {
        source: crate::observation::capability_source::CapabilityReadSource,
    },
    Resources {
        model: crate::model::session::SessionModelReadSource,
        approval_mode: rustx_declarations::runtime::permission::mode::ExecutionPermissionMode,
        snapshot: Arc<crate::runtime::resources::RuntimeResourceSnapshot>,
        capability: crate::observation::capability_source::CapabilityReadSource,
        display: crate::observation::resource_source::ResourceReadSource,
    },

    AttemptAdmitted {
        attempt_id: AttemptId,
        model: crate::model::session::AttemptModelReadSource,
        resource_revision: crate::runtime::identity::RuntimeResourceRevision,
        approval_mode: ApprovalMode,
    },
    SessionModelChanged {
        model: crate::model::session::SessionModelReadSource,
    },
    Shutdown,
    PendingHead {
        owner: &'static str,
        cut: crate::runtime::identity::ObservationCollectionCut,
        head: Vec<crate::observation::interaction::ViewInteractionHeader>,
    },
    InteractionPending {
        interaction: crate::observation::interaction::ViewInteractionHeader,
        audit: Option<(RuntimeEventEnvelope, TranscriptCursor)>,
    },
    InteractionSettled {
        interaction: InteractionRef,
        audit: Option<(RuntimeEventEnvelope, TranscriptCursor)>,
    },
    ConfigurationApplied,
    #[cfg(test)]
    InteractionRemoved {
        interaction: InteractionRef,
    },
    DurableFailure,
    DurabilityFailed {
        operation: String,
        diagnostic: String,
    },
}

pub(crate) struct ObservationFacts<'a> {
    next: Option<&'a ConversationObservation>,
    parents: Vec<std::slice::Iter<'a, ConversationObservation>>,
}
impl ConversationObservation {
    fn source_sequence(&self) -> Option<u64> {
        match self {
            Self::Published {
                journal_sequence, ..
            } => Some(*journal_sequence),
            Self::CanonicalCommitted { batch, .. } => Some(batch.read_cut.read.journal),
            Self::CollectionProof { observation, .. }
            | Self::ToolOccurrenceProof { observation, .. } => observation.source_sequence(),
            _ => None,
        }
    }
    pub(crate) fn facts(&self) -> ObservationFacts<'_> {
        ObservationFacts {
            next: Some(self),
            parents: Vec::new(),
        }
    }
}
impl<'a> Iterator for ObservationFacts<'a> {
    type Item = &'a ConversationObservation;
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let observation = match self.next.take() {
                Some(observation) => observation,
                None => loop {
                    let parent = self.parents.last_mut()?;
                    if let Some(observation) = parent.next() {
                        break observation;
                    }
                    self.parents.pop();
                },
            };
            match observation {
                ConversationObservation::ObservationBatch(observations)
                | ConversationObservation::JournalBatch { observations, .. } => {
                    self.parents.push(observations.iter());
                }
                ConversationObservation::Published { observation, .. }
                | ConversationObservation::CollectionProof { observation, .. }
                | ConversationObservation::ToolOccurrenceProof { observation, .. } => {
                    self.next = Some(observation);
                }
                fact => return Some(fact),
            }
        }
    }
}

#[cfg(test)]
struct FixtureJournal {
    recorder: Arc<crate::scripted_suites::support::native_journal::NativeJournalRecorder>,
    cursor: Mutex<u64>,
}

/// The tiny synchronization boundary between the conversation runtime and
/// its observation consumers (the session view projection).
///
/// This type is the leaf of the lock graph: it owns one mutex over a small
/// state struct plus a `Notify` and calls nothing.
///
/// Two reliable/disposable delivery classes (Issue #178) live side by side
/// behind the one lock: the reliable FIFO of semantic/lifecycle
/// observations, plus two disposable latest-value lanes — subagent activity
/// snapshots keyed by subagent identity, and live (not-yet-durable)
/// foreground tool progress keyed by tool call. Each disposable lane is
/// bounded by the number of active publishers (subagents, in-flight tool
/// calls) — never by the number of updates — so disposable observation
/// traffic provably never consumes queue capacity, synchronization
/// authority, or terminal progress required by the reliable lane.
pub(crate) struct PendingObservations {
    admission_publication: Mutex<()>,
    state: Mutex<PendingState>,
    notify: tokio::sync::Notify,
    /// Set with every wake, cleared by a Journal drain before it reads. A
    /// drain with nothing signaled since the previous one has no new source
    /// to read: every commit and queued fact signals.
    source_signaled: AtomicBool,
    #[cfg(test)]
    diagnostic: Mutex<QueueDiagnostic>,
    journal: std::sync::OnceLock<std::sync::Weak<rustx_session::Session>>,
    #[cfg(test)]
    fixture_journal: std::sync::OnceLock<FixtureJournal>,
    closed: AtomicBool,
    /// Test-only worker-exit signal, so worker termination is observable
    /// deterministically instead of by timeout.
    #[cfg(test)]
    worker_exit: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    #[cfg(test)]
    parked: AtomicBool,
}

#[cfg(test)]
#[derive(Default)]
struct QueueDiagnostic {
    source_signals: usize,
    drain: Option<(&'static str, std::time::Instant)>,
    window: Option<(u64, u64)>,
    committed: Option<(Option<u64>, std::time::Instant)>,
    woke: Option<std::time::Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NativeReceiptInstallation {
    Installed,
    Unavailable,
}
impl NativeReceiptInstallation {
    pub(crate) fn is_installed(self) -> bool {
        self == Self::Installed
    }
}

pub(crate) trait PublicationProjectionCommit: Send + Sync {
    fn native_actor(
        &self,
        observation: &ConversationObservation,
    ) -> Option<NativeReceiptInstallation>;
    fn native_owner(
        &self,
        observation: &ConversationObservation,
        batch: Option<&rustx_session::observation::NativeObservationBatch>,
    ) -> NativeReceiptInstallation;
    fn native_batch(
        &self,
        batch: &rustx_session::observation::NativeObservationBatch,
    ) -> NativeReceiptInstallation;
    fn native_manual_compaction(
        &self,
        request: Option<&crate::runtime::identity::ManualCompactionRequestId>,
        batch: Option<&rustx_session::observation::NativeObservationBatch>,
    ) -> NativeReceiptInstallation;
    fn native_goal(
        &self,
        receipt: &rustx_session::GoalObservationReceipt,
    ) -> NativeReceiptInstallation;
    fn native_pending(
        &self,
        receipt: Option<&rustx_session::PendingObservationReceipt>,
        cut: &rustx_session::reading::ConversationReadCut,
    );
    fn opened(&self, attempt: &AttemptId, start: &PublicationStreamStart);
    fn frame(
        &self,
        attempt: &AttemptId,
        frame: &PublicationFrame,
        output: &rustx_session::stream::ReleasedOutput,
    );
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum OpeningUserPreview {
    #[default]
    Unobserved,
    Observed {
        preview: Option<String>,
    },
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SessionObservationMetadata {
    pub(crate) human_activity_at: Option<chrono::DateTime<chrono::Utc>>,
    pub(crate) opening_preview: OpeningUserPreview,
    pub(crate) first_human_position: Option<u64>,
    pub(crate) model_generation: u64,
    pub(crate) closed: bool,
}
impl SessionObservationMetadata {
    fn fold_canonical(&mut self, batch: &rustx_session::CanonicalObservationBatch) {
        if self.first_human_position.is_none() {
            self.first_human_position = batch.first_human_position;
        }
        self.fold(
            batch.human_activity_at,
            batch.has_opening_user,
            batch.opening_preview.as_deref(),
        );
    }
    fn fold(
        &mut self,
        activity: Option<chrono::DateTime<chrono::Utc>>,
        opening: bool,
        preview: Option<&str>,
    ) {
        if let Some(activity) = activity {
            self.human_activity_at = Some(
                self.human_activity_at
                    .map_or(activity, |previous| previous.max(activity)),
            );
        }
        if opening && self.opening_preview == OpeningUserPreview::Unobserved {
            self.opening_preview = OpeningUserPreview::Observed {
                preview: preview.map(str::to_owned),
            };
        }
    }
}

pub(crate) struct ObservationFanout {
    activity: tokio::sync::watch::Sender<()>,
    pub(crate) trace_live: crate::session_view::trace::live_inspection::LiveInspection,
    primary: Arc<PendingObservations>,
    /// Serializes publication and close so every consumer sees the same
    /// observation order and no subscriber is closed halfway through a
    /// publication.
    dispatch: Mutex<()>,
    session_metadata: tokio::sync::watch::Sender<SessionObservationMetadata>,

    publication_projection: std::sync::OnceLock<Arc<dyn PublicationProjectionCommit>>,
    child_activity: Mutex<(
        crate::runtime::subagent::activity::SubagentObservationProjector,
        tokio::sync::watch::Sender<crate::runtime::subagent::activity::SubagentObservation>,
    )>,
}

impl ObservationFanout {
    pub(crate) fn new(primary: Arc<PendingObservations>) -> Self {
        Self {
            primary,
            activity: tokio::sync::watch::channel(()).0,
            trace_live: crate::session_view::trace::live_inspection::LiveInspection::default(),
            dispatch: Mutex::new(()),
            session_metadata: tokio::sync::watch::channel(SessionObservationMetadata::default()).0,

            publication_projection: std::sync::OnceLock::new(),
            child_activity: Mutex::new((
                crate::runtime::subagent::activity::SubagentObservationProjector::default(),
                tokio::sync::watch::channel(
                    crate::runtime::subagent::activity::SubagentObservation::default(),
                )
                .0,
            )),
        }
    }

    pub(crate) fn admission_publication(&self) -> std::sync::MutexGuard<'_, ()> {
        self.primary
            .admission_publication
            .lock()
            .expect("admission publication")
    }

    pub(crate) fn activity_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.activity.subscribe()
    }

    pub(crate) fn session_metadata(
        &self,
    ) -> tokio::sync::watch::Receiver<SessionObservationMetadata> {
        self.session_metadata.subscribe()
    }

    fn canonical_metadata(&self, batch: &rustx_session::CanonicalObservationBatch) {
        self.session_metadata.send_if_modified(|metadata| {
            let previous = metadata.clone();
            metadata.fold_canonical(batch);
            *metadata != previous
        });
    }

    pub(crate) fn child_activity(
        &self,
    ) -> tokio::sync::watch::Receiver<crate::runtime::subagent::activity::SubagentObservation> {
        self.child_activity
            .lock()
            .expect("native activity slot")
            .1
            .subscribe()
    }

    pub(crate) fn child_settled(&self) {
        let mut activity = self.child_activity.lock().expect("native activity slot");
        activity.0.native_settlement();
        let value = activity.0.observation().clone();
        activity.1.send_replace(value);
    }

    fn fold_child_activity(&self, observation: &ConversationObservation) {
        let mut activity = self.child_activity.lock().expect("native activity slot");
        for fact in observation.facts() {
            if matches!(
                fact,
                ConversationObservation::PendingHead { .. }
                    | ConversationObservation::InteractionPending { .. }
                    | ConversationObservation::InteractionSettled { .. }
                    | ConversationObservation::DurabilityFailed { .. }
            ) {
                self.activity.send_replace(());
            }
            if activity.0.fold(fact, chrono::Utc::now()) {
                let value = activity.0.observation().clone();
                activity.1.send_replace(value);
            }
        }
    }

    pub(crate) fn install_publication_projection(
        &self,
        projection: Arc<dyn PublicationProjectionCommit>,
    ) {
        assert!(
            self.publication_projection.set(projection).is_ok(),
            "one native publication projection owner"
        );
    }

    #[must_use]
    #[cfg(test)]
    pub(crate) fn primary(&self) -> Arc<PendingObservations> {
        Arc::clone(&self.primary)
    }

    pub(crate) fn push(
        &self,
        observation: &ConversationObservation,
    ) -> Option<NativeReceiptInstallation> {
        let dispatch = self
            .dispatch
            .lock()
            .expect("observation fan-out dispatch lock poisoned");
        for fact in observation.facts() {
            if matches!(
                fact,
                ConversationObservation::SessionModelChanged { .. }
                    | ConversationObservation::Resources { .. }
            ) {
                self.session_metadata.send_modify(|metadata| {
                    metadata.model_generation = metadata.model_generation.saturating_add(1);
                });
            }
            if let ConversationObservation::CanonicalCommitted { batch, .. } = fact {
                self.canonical_metadata(batch);
            }
        }
        self.fold_child_activity(observation);
        let installed = self
            .publication_projection
            .get()
            .and_then(|projection| projection.native_actor(observation));
        if installed.is_some() {
            self.primary.retire_lifecycle(observation);
        } else {
            self.primary.push(observation.clone());
        }
        drop(dispatch);
        installed
    }

    pub(crate) fn observe_tool_execution(
        &self,
        event: &RuntimeEvent,
        occurrence: Option<&rustx_events::types::ToolObservationOccurrence>,
    ) {
        {
            let mut activity = self.child_activity.lock().expect("native activity slot");
            if activity.0.native_event(event) {
                let value = activity.0.observation().clone();
                activity.1.send_replace(value);
            }
        }
        self.trace_live.event(event, occurrence);
        let apply = |queue: &PendingObservations| match event {
            RuntimeEvent::ToolExecutionStarted { tool_call_id, .. } => {
                if let Some(occurrence) = occurrence {
                    queue.tool_started(tool_call_id, occurrence);
                }
            }
            RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. }
            | RuntimeEvent::ToolExecutionFailed { tool_call_id, .. } => {
                queue.tool_retired(tool_call_id, occurrence);
            }
            _ => {}
        };
        apply(&self.primary);
    }

    pub(crate) fn source_failed(&self) {
        use rustx_session::presentation::JournalObserver;
        self.primary.committed(None, Vec::new());
    }

    pub(crate) fn native_pending(
        &self,
        receipt: Option<&Arc<rustx_session::PendingObservationReceipt>>,
        cut: &rustx_session::reading::ConversationReadCut,
    ) {
        if let Some(projection) = self.publication_projection.get() {
            projection.native_pending(receipt.map(Arc::as_ref), cut);
            self.primary.signal();
        } else if let Some(receipt) = receipt {
            self.primary
                .push(ConversationObservation::PendingReceipt(Arc::clone(receipt)));
        }
        if receipt.is_none() {
            self.source_failed();
        }
    }

    pub(crate) fn native_goal(
        &self,
        receipt: &rustx_session::GoalObservationReceipt,
    ) -> NativeReceiptInstallation {
        if let Some(projection) = self.publication_projection.get() {
            projection.native_goal(receipt)
        } else {
            NativeReceiptInstallation::Unavailable
        }
    }

    pub(crate) fn native_owner(
        &self,
        observation: &ConversationObservation,
        batch: Option<&rustx_session::observation::NativeObservationBatch>,
    ) -> NativeReceiptInstallation {
        let _dispatch = self.dispatch.lock().expect("native owner dispatch");
        self.fold_child_activity(observation);
        if let Some(canonical) = batch.and_then(|batch| batch.canonical.as_ref()) {
            self.canonical_metadata(canonical);
        }
        let installed = self
            .publication_projection
            .get()
            .map_or(NativeReceiptInstallation::Unavailable, |projection| {
                projection.native_owner(observation, batch)
            });
        self.primary.retire_lifecycle(observation);
        installed
    }

    pub(crate) fn native_manual_compaction(
        &self,
        request: Option<&crate::runtime::identity::ManualCompactionRequestId>,
        batch: Option<&rustx_session::observation::NativeObservationBatch>,
    ) -> NativeReceiptInstallation {
        let _dispatch = self.dispatch.lock().expect("manual compaction publication");
        if let Some(canonical) = batch.and_then(|batch| batch.canonical.as_deref()) {
            self.canonical_metadata(canonical);
        }
        if let Some(projection) = self.publication_projection.get() {
            projection.native_manual_compaction(request, batch)
        } else {
            NativeReceiptInstallation::Unavailable
        }
    }

    pub(crate) fn native_batch(
        &self,
        batch: &rustx_session::observation::NativeObservationBatch,
    ) -> NativeReceiptInstallation {
        if let Some(canonical) = &batch.canonical {
            self.canonical_metadata(canonical);
        }
        if let Some(projection) = self.publication_projection.get() {
            let installed = projection.native_batch(batch);
            self.primary.signal();
            installed
        } else {
            NativeReceiptInstallation::Unavailable
        }
    }

    pub(crate) fn publication_opened(&self, attempt: &AttemptId, start: &PublicationStreamStart) {
        if let Some(projection) = self.publication_projection.get() {
            projection.opened(attempt, start);
        }
    }
    pub(crate) fn publication_frame(
        &self,
        attempt: &AttemptId,
        frame: &PublicationFrame,
        output: &rustx_session::stream::ReleasedOutput,
    ) {
        if let Some(projection) = self.publication_projection.get() {
            projection.frame(attempt, frame, output);
        }
    }

    pub(crate) fn close(&self) {
        let _dispatch = self
            .dispatch
            .lock()
            .expect("observation fan-out dispatch lock poisoned");
        self.session_metadata
            .send_modify(|metadata| metadata.closed = true);
        self.primary.close();
    }
}

struct PendingState {
    committed_through: Option<u64>,
    journal_read: u64,
    headers: VecDeque<rustx_session::observation::ObservationEventWitness>,
    journal_failed: bool,
    reliable: VecDeque<ConversationObservation>,
    pending_head: Option<Arc<rustx_session::PendingObservationReceipt>>,
    latest_activity: BTreeMap<SubagentId, ConversationObservation>,
    latest_offhead_activity: Option<ConversationObservation>,
    activity_cut: Option<crate::runtime::identity::ObservationCollectionCut>,
    latest_progress: BTreeMap<(u64, u32), ConversationObservation>,
    progress_owners: BTreeMap<usize, (ToolCallId, rustx_events::types::ToolObservationOccurrence)>,
    #[cfg(test)]
    fixture_progress: BTreeMap<ToolCallId, ConversationObservation>,
    #[cfg(test)]
    fixture_progress_counts: (u64, u64),
}

impl PendingObservations {
    pub(crate) fn new() -> Self {
        Self {
            admission_publication: Mutex::new(()),
            state: Mutex::new(PendingState {
                committed_through: None,
                journal_read: 0,
                headers: VecDeque::new(),
                journal_failed: false,
                reliable: VecDeque::new(),
                pending_head: None,
                latest_activity: BTreeMap::new(),
                latest_offhead_activity: None,
                activity_cut: None,
                latest_progress: BTreeMap::new(),
                progress_owners: BTreeMap::new(),
                #[cfg(test)]
                fixture_progress: BTreeMap::new(),
                #[cfg(test)]
                fixture_progress_counts: (0, 0),
            }),
            notify: tokio::sync::Notify::new(),
            source_signaled: AtomicBool::new(true),
            #[cfg(test)]
            diagnostic: Mutex::new(QueueDiagnostic::default()),
            journal: std::sync::OnceLock::new(),
            #[cfg(test)]
            fixture_journal: std::sync::OnceLock::new(),
            closed: AtomicBool::new(false),
            #[cfg(test)]
            worker_exit: Mutex::new(None),
            #[cfg(test)]
            parked: AtomicBool::new(false),
        }
    }

    pub(crate) fn bind_journal(&self, store: &Arc<rustx_session::Session>, through: u64) {
        if self.journal.set(Arc::downgrade(store)).is_ok() {
            self.state
                .lock()
                .expect("native pending observations")
                .journal_read = through;
        }
    }

    pub(crate) fn retire_lifecycle(&self, observation: &ConversationObservation) {
        let mut state = self.state.lock().expect("native disposable activity owner");
        if let ConversationObservation::CollectionProof {
            owner: "agents",
            cut,
            ordinal,
            ..
        } = observation
        {
            if state
                .activity_cut
                .is_none_or(|previous| cut.generation >= previous.generation)
            {
                state.activity_cut = Some(*cut);
                state.latest_offhead_activity = None;
            }
            if let Some(position) =
                ordinal.and_then(|position| cut.total.checked_sub(position.saturating_add(1)))
            {
                state.latest_activity.retain(|_, previous| {
                    if let ConversationObservation::CollectionProof {
                        cut: previous_cut,
                        ordinal: Some(previous_ordinal),
                        ..
                    } = previous
                    {
                        previous_cut
                            .total
                            .checked_sub(previous_ordinal.saturating_add(1))
                            != Some(position)
                    } else {
                        true
                    }
                });
            }
        }
        for fact in observation.facts() {
            if let ConversationObservation::SubagentLifecycle { snapshot, .. } = fact {
                state.latest_activity.remove(&snapshot.subagent_id);
            }
        }
    }

    pub(crate) fn push(&self, observation: ConversationObservation) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let mut state = self
            .state
            .lock()
            .expect("pending observation queue lock poisoned");
        if let ConversationObservation::PendingReceipt(receipt) = observation {
            state.pending_head = Some(receipt);
            drop(state);
            self.signal();
            return;
        }
        let observation = if let ConversationObservation::Published {
            journal_sequence,
            observation,
        } = observation
        {
            if self.journal.get().is_some() {
                state.committed_through = Some(
                    state
                        .committed_through
                        .map_or(journal_sequence, |previous| previous.max(journal_sequence)),
                );
                if matches!(
                    observation.as_ref(),
                    ConversationObservation::JournalSourceReady
                ) {
                    drop(state);
                    self.signal();
                    return;
                }
                ConversationObservation::Published {
                    journal_sequence,
                    observation,
                }
            } else {
                *observation
            }
        } else {
            observation
        };
        for fact in observation.facts() {
            if let ConversationObservation::SubagentLifecycle { snapshot, .. } = fact {
                state.latest_activity.remove(&snapshot.subagent_id);
            }
        }
        if let ConversationObservation::CollectionProof {
            owner: "agents",
            cut,
            ordinal,
            observation: inner,
        } = &observation
        {
            if let ConversationObservation::SubagentActivity(snapshot) = inner.as_ref() {
                Self::coalesce_native_activity(
                    &mut state,
                    *cut,
                    *ordinal,
                    snapshot.subagent_id.clone(),
                    observation,
                );
                drop(state);
                self.signal();
                return;
            }
            if let ConversationObservation::SubagentLifecycle { snapshot, .. } = inner.as_ref() {
                state.latest_activity.remove(&snapshot.subagent_id);
            }
        }
        Self::enqueue(&mut state, observation, self.journal.get().is_some());
        drop(state);
        self.signal();
    }

    fn coalesce_native_activity(
        state: &mut PendingState,
        cut: crate::runtime::identity::ObservationCollectionCut,
        ordinal: Option<u64>,
        identity: SubagentId,
        observation: ConversationObservation,
    ) {
        if state
            .activity_cut
            .is_some_and(|previous| cut.generation < previous.generation)
        {
            return;
        }
        state.activity_cut = Some(cut);
        state.latest_activity.retain(|_, observation| {
            if let ConversationObservation::CollectionProof {
                cut: previous,
                ordinal: Some(position),
                ..
            } = observation
            {
                cut.total
                    .checked_sub(previous.total)
                    .and_then(|added| position.checked_add(added))
                    .is_some_and(|position| position < 32)
            } else {
                false
            }
        });
        if let Some(position) = ordinal.filter(|position| *position < 32) {
            let native_position = cut.total.checked_sub(position.saturating_add(1));
            state.latest_activity.retain(|_, previous| {
                if let ConversationObservation::CollectionProof {
                    cut: previous_cut,
                    ordinal: Some(previous_ordinal),
                    ..
                } = previous
                {
                    previous_cut
                        .total
                        .checked_sub(previous_ordinal.saturating_add(1))
                        != native_position
                } else {
                    false
                }
            });
            state.latest_activity.insert(identity, observation);
        } else {
            state.latest_offhead_activity = Some(observation);
        }
    }

    fn enqueue(
        state: &mut PendingState,
        observation: ConversationObservation,
        journal_bound: bool,
    ) {
        #[cfg(not(test))]
        let _ = journal_bound;
        match observation {
            ConversationObservation::SubagentActivity(snapshot) => {
                state.latest_activity.insert(
                    snapshot.subagent_id.clone(),
                    ConversationObservation::SubagentActivity(snapshot),
                );
            }
            ConversationObservation::ToolProgress {
                ref tool_call_id, ..
            } => {
                #[cfg(test)]
                {
                    state.fixture_progress_counts.0 =
                        state.fixture_progress_counts.0.saturating_add(1);
                }
                if let Some(occurrence) = state
                    .progress_owners
                    .get(&tool_call_id.shared_source_token())
                    .map(|(_, occurrence)| occurrence.clone())
                {
                    #[cfg(test)]
                    {
                        state.fixture_progress_counts.1 =
                            state.fixture_progress_counts.1.saturating_add(1);
                    }
                    let key = (occurrence.ledger_position, occurrence.block_index.get());
                    state.latest_progress.insert(
                        key,
                        ConversationObservation::ToolOccurrenceProof {
                            occurrence,
                            observation: Box::new(observation),
                        },
                    );
                } else {
                    #[cfg(test)]
                    if !journal_bound {
                        state
                            .fixture_progress
                            .insert(tool_call_id.clone(), observation);
                    }
                }
            }
            ConversationObservation::SubagentLifecycle { agent, snapshot } => {
                state.latest_activity.remove(&snapshot.subagent_id);
                state
                    .reliable
                    .push_back(ConversationObservation::SubagentLifecycle { agent, snapshot });
            }
            #[cfg(test)]
            ConversationObservation::Event { ref event, .. }
                if matches!(
                    event,
                    RuntimeEvent::ToolExecutionCompleted { .. }
                        | RuntimeEvent::ToolExecutionFailed { .. }
                ) =>
            {
                let (RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. }
                | RuntimeEvent::ToolExecutionFailed { tool_call_id, .. }) = event
                else {
                    unreachable!("the match guard admits exactly the two settlement facts")
                };
                if let Some((_, occurrence)) = state
                    .progress_owners
                    .remove(&tool_call_id.shared_source_token())
                {
                    state
                        .latest_progress
                        .remove(&(occurrence.ledger_position, occurrence.block_index.get()));
                }
                #[cfg(test)]
                state.fixture_progress.remove(tool_call_id);
                state.reliable.push_back(observation);
            }
            other => state.reliable.push_back(other),
        }
    }

    fn tool_started(
        &self,
        call_id: &ToolCallId,
        occurrence: &rustx_events::types::ToolObservationOccurrence,
    ) {
        if occurrence.tool_ordinal >= 32 {
            return;
        }
        let mut state = self.state.lock().expect("native tool progress source");
        let token = call_id.shared_source_token();
        if state.progress_owners.len() < 32 || state.progress_owners.contains_key(&token) {
            state
                .progress_owners
                .insert(token, (call_id.clone(), occurrence.clone()));
        }
    }
    fn tool_retired(
        &self,
        call_id: &ToolCallId,
        occurrence: Option<&rustx_events::types::ToolObservationOccurrence>,
    ) {
        let mut state = self.state.lock().expect("native tool progress source");
        if state
            .progress_owners
            .get(&call_id.shared_source_token())
            .is_some_and(|(_, current)| occurrence.is_none_or(|native| native == current))
            && let Some((_, current)) = state.progress_owners.remove(&call_id.shared_source_token())
        {
            state
                .latest_progress
                .remove(&(current.ledger_position, current.block_index.get()));
        }
    }

    pub(crate) fn drain(&self) -> Vec<ConversationObservation> {
        if let Some(store) = self.journal.get().and_then(std::sync::Weak::upgrade) {
            return self.drain_journal(store.as_ref());
        }
        let mut state = self
            .state
            .lock()
            .expect("pending observation queue lock poisoned");
        #[cfg(test)]
        if self.parked.load(Ordering::Acquire) {
            return Vec::new();
        }
        let mut drained: Vec<ConversationObservation> = state.reliable.drain(..).collect();
        if let Some(receipt) = state.pending_head.take() {
            drained.push(ConversationObservation::PendingReceipt(receipt));
        }
        drained.extend(std::mem::take(&mut state.latest_progress).into_values());
        #[cfg(test)]
        drained.extend(std::mem::take(&mut state.fixture_progress).into_values());
        drained.extend(std::mem::take(&mut state.latest_activity).into_values());
        drained.extend(state.latest_offhead_activity.take());
        if state.committed_through.is_some() || state.journal_failed {
            let committed = state.committed_through.take();
            let through = if std::mem::take(&mut state.journal_failed) {
                None
            } else {
                committed
            };
            vec![ConversationObservation::JournalBatch {
                through,
                observations: drained,
            }]
        } else if drained.is_empty() {
            Vec::new()
        } else {
            vec![ConversationObservation::ObservationBatch(drained)]
        }
    }

    pub(crate) fn committed_journal_frontier(&self) -> u64 {
        let state = self.state.lock().expect("native source cursor");
        state.journal_read.max(state.committed_through.unwrap_or(0))
    }

    fn journal_source_window(&self) -> Result<Option<(u64, u64)>, ()> {
        let _admission = self
            .admission_publication
            .lock()
            .expect("admission publication");
        let state = self.state.lock().expect("native source cursor");
        #[cfg(test)]
        if self.parked.load(Ordering::Acquire) {
            return Ok(None);
        }
        if state.journal_failed {
            return Err(());
        }
        Ok(Some((
            state.journal_read,
            state.committed_through.unwrap_or(state.journal_read),
        )))
    }

    fn journal_witness_page(
        &self,
        store: &rustx_session::Session,
        after: u64,
        through: u64,
    ) -> Option<Vec<rustx_session::observation::ObservationEventWitness>> {
        let end =
            through.min(after.saturating_add(rustx_session::presentation::JOURNAL_WINDOW as u64));
        let mut page = Vec::with_capacity(usize::try_from(end - after).ok()?);
        let mut cursor = after;
        while cursor < end {
            let mut state = self.state.lock().expect("journal headers");
            while state
                .headers
                .front()
                .is_some_and(|header| header.sequence <= cursor)
            {
                state.headers.pop_front();
            }
            while cursor < end
                && state
                    .headers
                    .front()
                    .is_some_and(|header| header.sequence == cursor + 1)
            {
                page.push(state.headers.pop_front().expect("next committed event"));
                cursor += 1;
            }
            drop(state);
            if cursor < end {
                cursor += 1;
                page.push(store.observation_event_witness(cursor, through).ok()??);
            }
        }
        Some(page)
    }

    #[allow(clippy::too_many_lines)]
    fn drain_journal(&self, store: &rustx_session::Session) -> Vec<ConversationObservation> {
        #[cfg(test)]
        self.drain_stage("window");
        let signaled = self.source_signaled.swap(false, Ordering::AcqRel);
        let (after, through) = match self.journal_source_window() {
            Ok(Some(window)) => window,
            Ok(None) => return Vec::new(),
            Err(()) => {
                return vec![ConversationObservation::JournalBatch {
                    through: None,
                    observations: Vec::new(),
                }];
            }
        };
        if !signaled {
            return Vec::new();
        }
        #[cfg(test)]
        {
            let mut diagnostic = self.diagnostic.lock().unwrap();
            diagnostic.window = Some((after, through));
        }
        #[cfg(test)]
        self.drain_stage("witness");
        let Some(facts) = self.journal_witness_page(store, after, through) else {
            self.source_read_failed();
            return Vec::new();
        };
        #[cfg(test)]
        self.drain_stage("cursor");
        let mut state = self.state.lock().expect("native source cursor");
        if state.journal_read != after {
            self.source_signaled.store(true, Ordering::Release);
            return Vec::new();
        }
        let current_sources = usize::from(state.pending_head.is_some())
            + usize::from(!state.latest_progress.is_empty())
            + usize::from(!state.latest_activity.is_empty())
            + usize::from(state.latest_offhead_activity.is_some());
        let capacity = facts
            .len()
            .saturating_add(state.reliable.len())
            .saturating_add(current_sources)
            .min(32);
        let mut transitions = Vec::with_capacity(capacity);
        let mut facts = facts.into_iter();
        while let Some(witness) = facts.next() {
            let sequence = witness.sequence;
            while transitions.len() < 32
                && state
                    .reliable
                    .front()
                    .is_some_and(|item| item.source_sequence().is_none_or(|owned| owned < sequence))
            {
                transitions.push(
                    state
                        .reliable
                        .pop_front()
                        .expect("native independently owned transition"),
                );
            }
            if transitions.len() == 32 {
                let space = rustx_session::presentation::JOURNAL_WINDOW - state.headers.len();
                for remaining in std::iter::once(witness).chain(facts).rev().take(space) {
                    state.headers.push_front(remaining);
                }
                break;
            }
            let proofs = state
                .reliable
                .iter()
                .take(32)
                .take_while(|item| item.source_sequence() == Some(sequence))
                .count();
            let mut observations = Vec::with_capacity(proofs + 1);
            while observations.len() < 32
                && state
                    .reliable
                    .front()
                    .is_some_and(|item| item.source_sequence() == Some(sequence))
            {
                observations.push(state.reliable.pop_front().expect("native queued proof"));
            }
            observations.push(ConversationObservation::JournalFact(witness));
            state.journal_read = sequence;
            transitions.push(ConversationObservation::JournalBatch {
                through: Some(sequence),
                observations,
            });
        }
        if transitions.is_empty() && through == after {
            while transitions.len() < 32
                && state
                    .reliable
                    .front()
                    .is_some_and(|item| item.source_sequence().is_none_or(|owned| owned <= after))
            {
                transitions.push(state.reliable.pop_front().expect("native finite proof"));
            }
        }
        Self::drain_current_sources(&mut state, through, &mut transitions);
        let more = state.pending_head.is_some()
            || state.journal_read < through
            || state.reliable.front().is_some_and(|item| {
                item.source_sequence()
                    .is_none_or(|owned| owned <= state.journal_read)
            })
            || (state.journal_read == through
                && (!state.latest_progress.is_empty()
                    || !state.latest_activity.is_empty()
                    || state.latest_offhead_activity.is_some()));
        drop(state);
        if more {
            self.signal();
        }
        #[cfg(test)]
        self.drain_stage("idle");
        transitions
    }
    fn drain_current_sources(
        state: &mut PendingState,
        through: u64,
        transitions: &mut Vec<ConversationObservation>,
    ) {
        if transitions.len() < 32
            && let Some(receipt) = state.pending_head.take()
        {
            transitions.push(ConversationObservation::PendingReceipt(receipt));
        }
        if state.journal_read == through && state.reliable.is_empty() {
            if transitions.len() < 32
                && let Some((_, observation)) = state.latest_progress.pop_first()
            {
                transitions.push(observation);
            }
            if transitions.len() < 32
                && let Some((_, observation)) = state.latest_activity.pop_first()
            {
                transitions.push(observation);
            }
            if transitions.len() < 32
                && let Some(observation) = state.latest_offhead_activity.take()
            {
                transitions.push(observation);
            }
        }
    }

    fn source_read_failed(&self) {
        self.state
            .lock()
            .expect("native source read state")
            .journal_failed = true;
    }

    fn signal(&self) {
        #[cfg(test)]
        {
            self.diagnostic.lock().unwrap().source_signals += 1;
        }
        self.source_signaled.store(true, Ordering::Release);
        self.notify.notify_one();
    }

    /// Waits for the next push or for close.
    ///
    /// `Notify::notify_one` stores one permit even with no waiter, so a
    /// push or a close between two waits is never missed.
    pub(crate) async fn wait(&self) {
        self.notify.notified().await;
        #[cfg(test)]
        {
            self.diagnostic.lock().unwrap().woke = Some(std::time::Instant::now());
        }
    }

    pub(crate) fn has_unpublished(&self) -> bool {
        let state = self
            .state
            .lock()
            .expect("pending observation queue lock poisoned");
        self.journal.get().is_some()
            && state
                .committed_through
                .is_some_and(|through| state.journal_read < through)
    }

    pub(crate) fn can_publish_prepared_reads(&self) -> bool {
        #[cfg(test)]
        if self.parked.load(Ordering::Acquire) {
            return false;
        }
        !self.closed.load(Ordering::Acquire)
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub(crate) fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut state = self
            .state
            .lock()
            .expect("pending observation queue lock poisoned");
        state.reliable.clear();
        state.headers.clear();
        state.committed_through = None;
        state.journal_failed = false;
        state.pending_head = None;
        state.latest_activity.clear();
        state.latest_offhead_activity = None;
        state.activity_cut = None;
        state.latest_progress.clear();
        state.progress_owners.clear();
        #[cfg(test)]
        state.fixture_progress.clear();
        drop(state);
        self.signal();
    }

    #[cfg(test)]
    pub(crate) fn park(&self) {
        let _state = self
            .state
            .lock()
            .expect("pending observation queue lock poisoned");
        self.parked.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn unpark(&self) {
        {
            let _state = self
                .state
                .lock()
                .expect("pending observation queue lock poisoned");
            self.parked.store(false, Ordering::Release);
        }
        self.signal();
    }

    #[cfg(test)]
    pub(crate) fn settled(&self) -> bool {
        let state = self
            .state
            .lock()
            .expect("pending observation queue lock poisoned");
        state.reliable.is_empty()
            && state.pending_head.is_none()
            && state.latest_activity.is_empty()
            && state.latest_offhead_activity.is_none()
            && state.latest_progress.is_empty()
            && state.fixture_progress.is_empty()
            && state
                .committed_through
                .is_none_or(|through| state.journal_read >= through)
            && !state.journal_failed
    }

    #[cfg(test)]
    pub(crate) fn queued(&self) -> usize {
        let state = self
            .state
            .lock()
            .expect("pending observation queue lock poisoned");
        state.reliable.len()
            + state.latest_activity.len()
            + usize::from(state.latest_offhead_activity.is_some())
            + state.latest_progress.len()
            + state.fixture_progress.len()
    }

    #[cfg(test)]
    pub(crate) fn queued_lifecycle_records(&self) -> usize {
        self.state
            .lock()
            .expect("native lifecycle debt")
            .reliable
            .iter()
            .filter(|observation| {
                observation.facts().any(|fact| {
                    matches!(
                        fact,
                        ConversationObservation::SubagentLifecycle { .. }
                            | ConversationObservation::Background(_)
                    )
                })
            })
            .count()
    }

    #[cfg(test)]
    pub(crate) fn queued_activity(&self) -> usize {
        let state = self
            .state
            .lock()
            .expect("pending observation queue lock poisoned");
        state.latest_activity.len() + usize::from(state.latest_offhead_activity.is_some())
    }

    #[cfg(test)]
    pub(crate) fn queued_total(&self) -> usize {
        let state = self
            .state
            .lock()
            .expect("pending observation queue lock poisoned");
        state.reliable.len()
            + state.latest_activity.len()
            + usize::from(state.latest_offhead_activity.is_some())
            + state.latest_progress.len()
    }

    /// Installs the test-only worker-exit signal.
    #[cfg(test)]
    pub(crate) fn install_worker_exit_probe(&self, sender: std::sync::mpsc::Sender<()>) {
        *self
            .worker_exit
            .lock()
            .expect("worker exit probe lock poisoned") = Some(sender);
    }

    /// Fires the test-only worker-exit signal, once.
    #[cfg(test)]
    pub(crate) fn signal_worker_exit(&self) {
        if let Some(sender) = self
            .worker_exit
            .lock()
            .expect("worker exit probe lock poisoned")
            .take()
        {
            let _ = sender.send(());
        }
    }
}

impl rustx_session::presentation::JournalObserver for PendingObservations {
    fn committed(
        &self,
        through: Option<u64>,
        events: Vec<rustx_session::observation::ObservationEventWitness>,
    ) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let mut state = self
            .state
            .lock()
            .expect("pending observation queue lock poisoned");
        if let Some(through) = through {
            for event in events {
                if event.sequence > state.journal_read {
                    if state.headers.len() == rustx_session::presentation::JOURNAL_WINDOW {
                        state.headers.pop_front();
                    }
                    state.headers.push_back(event);
                }
            }
            state.journal_failed = false;
            state.committed_through = Some(
                state
                    .committed_through
                    .map_or(through, |previous| previous.max(through)),
            );
        } else {
            state.journal_failed = true;
        }
        drop(state);
        #[cfg(test)]
        {
            self.diagnostic.lock().unwrap().committed = Some((through, std::time::Instant::now()));
        }
        self.signal();
    }
}
#[cfg(test)]
impl PendingObservations {
    pub(crate) fn source_signal_count(&self) -> usize {
        self.diagnostic.lock().unwrap().source_signals
    }

    fn drain_stage(&self, name: &'static str) {
        self.diagnostic.lock().unwrap().drain = Some((name, std::time::Instant::now()));
    }

    pub(crate) fn source_progress_debug(&self) -> String {
        let Ok(state) = self.state.try_lock() else {
            return "queue state busy or poisoned".into();
        };
        let Ok(diagnostic) = self.diagnostic.try_lock() else {
            return "queue diagnostic busy or poisoned".into();
        };
        let stages = format!(
            "drain={:?} window={:?} committed={:?} woke_ago={:?}",
            diagnostic.drain.map(|(name, at)| (name, at.elapsed())),
            diagnostic.window,
            diagnostic
                .committed
                .map(|(through, at)| (through, at.elapsed())),
            diagnostic.woke.map(|at| at.elapsed())
        );
        format!(
            "owners={} progress={} reliable={} journal_read={} through={:?} failed={} reports={} matches={} pending_head={} activity={} offhead={} {stages}",
            state.progress_owners.len(),
            state.latest_progress.len(),
            state.reliable.len(),
            state.journal_read,
            state.committed_through,
            state.journal_failed,
            state.fixture_progress_counts.0,
            state.fixture_progress_counts.1,
            state.pending_head.is_some(),
            state.latest_activity.len(),
            state.latest_offhead_activity.is_some(),
        )
    }

    pub(crate) fn bind_fixture_journal(
        &self,
        recorder: Arc<crate::scripted_suites::support::native_journal::NativeJournalRecorder>,
        through: u64,
    ) {
        assert!(
            self.fixture_journal
                .set(FixtureJournal {
                    recorder,
                    cursor: Mutex::new(through)
                })
                .is_ok()
        );
    }

    pub(crate) fn next_fixture_fact(&self) -> Option<ConversationObservation> {
        let fixture = self.fixture_journal.get().expect("fixture Journal bound");
        let recorder = &fixture.recorder;
        let mut cursor = fixture
            .cursor
            .lock()
            .expect("fixture original Journal cursor");
        {
            let mut state = self.state.lock().expect("fixture finite observations");
            state.journal_failed = false;
            state.committed_through = None;
        }
        for envelope in recorder.read_after(*cursor) {
            *cursor = envelope.sequence;
            if let Some(attempt_id) = envelope.attempt_id {
                if *cursor < recorder.admitted_through() {
                    self.signal();
                }
                return Some(ConversationObservation::Event {
                    attempt_id,
                    event: envelope.event,
                });
            }
        }
        if *cursor < recorder.admitted_through() {
            self.signal();
            return None;
        }
        drop(cursor);
        let mut state = self.state.lock().expect("fixture finite observations");
        while let Some(observation) = state.reliable.pop_front() {
            let mut facts = observation.facts().cloned();
            let Some(first) = facts.next() else { continue };
            let tail = facts.collect::<Vec<_>>();
            if !tail.is_empty() {
                state
                    .reliable
                    .push_front(ConversationObservation::ObservationBatch(tail));
            }
            return Some(first);
        }
        if let Some(receipt) = state.pending_head.take() {
            return Some(ConversationObservation::PendingReceipt(receipt));
        }
        state
            .latest_progress
            .pop_first()
            .map(|(_, fact)| fact)
            .or_else(|| state.fixture_progress.pop_first().map(|(_, fact)| fact))
            .or_else(|| state.latest_activity.pop_first().map(|(_, fact)| fact))
            .or_else(|| state.latest_offhead_activity.take())
    }

    pub(crate) fn drain_fixture_facts(&self) -> Vec<ConversationObservation> {
        let fixture = self.fixture_journal.get().expect("fixture Journal bound");
        let recorder = &fixture.recorder;
        let mut cursor = fixture
            .cursor
            .lock()
            .expect("fixture original Journal cursor");
        let events = recorder.read_after(*cursor);
        if let Some(last) = events.last() {
            *cursor = last.sequence;
            if last.sequence < recorder.admitted_through() {
                self.signal();
            }
        }
        drop(cursor);
        let mut facts = events
            .into_iter()
            .filter_map(|envelope| {
                envelope
                    .attempt_id
                    .map(|attempt_id| ConversationObservation::Event {
                        attempt_id,
                        event: envelope.event,
                    })
            })
            .collect::<Vec<_>>();
        let queued = {
            let mut state = self.state.lock().expect("fixture finite observations");
            state.journal_failed = false;
            state.committed_through = None;
            let mut queued = state.reliable.drain(..).collect::<Vec<_>>();
            queued.extend(
                state
                    .pending_head
                    .take()
                    .map(ConversationObservation::PendingReceipt),
            );
            queued.extend(std::mem::take(&mut state.latest_progress).into_values());
            queued.extend(std::mem::take(&mut state.fixture_progress).into_values());
            queued.extend(std::mem::take(&mut state.latest_activity).into_values());
            queued.extend(state.latest_offhead_activity.take());
            queued
        };
        for observation in queued {
            facts.extend(observation.facts().cloned());
        }
        facts
    }

    pub(crate) fn committed_fixture(&self, events: Option<Vec<RuntimeEventEnvelope>>) {
        use rustx_session::presentation::JournalObserver;
        let Some(events) = events else {
            self.committed(None, Vec::new());
            return;
        };
        for event in events {
            if trace_fact_requires_publication(&event.event) {
                self.committed(Some(event.sequence), Vec::new());
            }
        }
    }
}

#[cfg(test)]
pub(crate) use rustx_session::trace::trace_fact_requires_publication;

#[cfg(test)]
mod tests {
    #[test]
    fn first_timestamp_less_human_wakes_after_runtime_preview_has_settled() {
        use rustx_transcript::message::types::{MessageBlock, UserSource};
        let store = rustx_session::Session::in_memory(ConversationId::new(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        ))
        .unwrap();
        store.initialize(&[]).unwrap();
        store.observe_commits();
        let fanout = ObservationFanout::new(Arc::new(PendingObservations::new()));
        let mut watch = fanout.session_metadata();
        let message = |id: &str, source: UserSource| {
            MessageBlock::User(rustx_transcript::message::types::UserMessageBlock {
                id: crate::runtime::identity::MessageId::new(id),
                content: vec![rustx_transcript::message::types::UserContentBlock::Text(
                    rustx_transcript::message::content::TextBlock { text: id.into() },
                )],
                source,
                kind: rustx_transcript::message::types::InboundKind::Message,
                timestamp: None,
            })
        };
        let runtime = store
            .append_canonical(&message("runtime", UserSource::Runtime))
            .unwrap();
        fanout.push(&ConversationObservation::CanonicalCommitted {
            attempt_id: None,
            batch: runtime.observation.unwrap(),
        });
        let previous = watch.borrow_and_update().clone();
        assert!(previous.first_human_position.is_none());
        let human = store
            .append_canonical(&message("human", UserSource::Human))
            .unwrap();
        fanout.push(&ConversationObservation::CanonicalCommitted {
            attempt_id: None,
            batch: human.observation.unwrap(),
        });
        assert!(watch.has_changed().unwrap());
        let changed = watch.borrow_and_update().clone();
        assert_eq!(changed.first_human_position, Some(2));
        assert_eq!(changed.opening_preview, previous.opening_preview);
        assert_eq!(changed.human_activity_at, previous.human_activity_at);
    }

    #[test]
    fn t20_session_metadata_keeps_first_boundary_and_maximum_activity_without_fifo() {
        let first = chrono::DateTime::parse_from_rfc3339("2026-10-07T12:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let mut metadata = super::SessionObservationMetadata::default();
        metadata.fold(None, true, None);
        for ordinal in 0..100_000 {
            metadata.fold(
                Some(first + chrono::Duration::seconds(ordinal)),
                true,
                Some("later user"),
            );
        }
        assert_eq!(
            metadata.opening_preview,
            super::OpeningUserPreview::Observed { preview: None },
            "an unrenderable first User boundary is settled"
        );
        assert_eq!(
            metadata.human_activity_at,
            Some(first + chrono::Duration::seconds(99_999))
        );
        metadata.fold(Some(first), false, Some("ignored preview"));
        assert_eq!(
            metadata.human_activity_at,
            Some(first + chrono::Duration::seconds(99_999))
        );
        let mut text = super::SessionObservationMetadata::default();
        text.fold(None, true, Some("opening"));
        text.fold(None, true, Some("later"));
        assert_eq!(
            text.opening_preview,
            super::OpeningUserPreview::Observed {
                preview: Some("opening".into())
            }
        );
    }

    use super::*;
    use crate::runtime::identity::{AgentId, ConversationId, ToolCallId};
    use crate::runtime::subagent::{SubagentObservation, SubagentState};

    #[test]
    fn t20_journal_recovers_evicted_headers_in_order_with_one_bounded_live_page() {
        use crate::runtime::identity::EventId;
        use rustx_session::Session;
        let conversation = ConversationId::new("conv_c8899c61-9925-71a2-b69d-b36bbca550c5");
        let store: Arc<rustx_session::Session> =
            Arc::new(Session::in_memory(conversation.clone()).unwrap());
        let queue = Arc::new(PendingObservations::new());
        queue.bind_journal(&store, 0);
        assert_eq!(store.observe_journal(queue.clone()).unwrap(), 0);
        queue.park();
        for ordinal in 0..73 {
            let envelope = |name: &str, event| RuntimeEventEnvelope {
                tool_occurrence: None,
                observation: None,
                event_id: EventId::new(format!("{name}-{ordinal}")),
                sequence: 0,
                conversation_id: conversation.clone(),
                attempt_id: Some(AttemptId::new(format!("attempt-{ordinal}"))),
                turn_id: None,
                timestamp: chrono::DateTime::UNIX_EPOCH,
                event,
            };
            let attempt_id = AttemptId::new(format!("attempt-{ordinal}"));
            store
                .append_fixture_event(envelope(
                    "started",
                    RuntimeEvent::AttemptStarted {
                        attempt_id: attempt_id.clone(),
                    },
                ))
                .unwrap();
            let event = store
                .append_fixture_event(envelope(
                    "source",
                    RuntimeEvent::AttemptFailed {
                        attempt_id,
                        error: rustx_events::types::AttemptFailure::Runtime {
                            error: rustx_transcript::runtime::types::RuntimeError::Internal {
                                message: "native diagnostic ".repeat(4096),
                            },
                        },
                    },
                ))
                .unwrap();
            queue.push(ConversationObservation::Published {
                journal_sequence: event.sequence,
                observation: Box::new(ConversationObservation::JournalSourceReady),
            });
            assert_eq!(queue.queued(), 0, "no event bodies in the delivery queue");
            assert!(
                queue.state.lock().unwrap().headers.len()
                    <= rustx_session::presentation::JOURNAL_WINDOW
            );
        }
        assert!(
            queue.drain().is_empty(),
            "manual source reader owns this schedule"
        );
        queue.unpark();
        assert_evicted_journal_pages(&store, &queue);
    }

    fn assert_evicted_journal_pages(store: &rustx_session::Session, queue: &PendingObservations) {
        let mut sequences = Vec::new();
        for expected in [32, 32, 32, 32, 18] {
            store.begin_query_work();
            let transitions = queue.drain();
            let reads = store.finish_query_work();
            if expected == 18 {
                assert!(
                    reads.is_empty(),
                    "the final live suffix is already in memory"
                );
            } else {
                assert!(
                    !reads.is_empty(),
                    "older pages must come from committed history"
                );
            }
            assert_eq!(transitions.len(), expected);
            assert!(
                transitions.capacity() <= expected,
                "short native pages do not reserve a full page of observation enums"
            );
            for transition in transitions {
                let ConversationObservation::JournalBatch {
                    through: Some(sequence),
                    observations,
                } = transition
                else {
                    panic!("complete native J transition");
                };
                assert_eq!(observations.len(), 1);
                assert_eq!(observations.capacity(), 1);
                let ConversationObservation::JournalFact(witness) = &observations[0] else {
                    panic!("finite source witness");
                };
                assert_eq!(witness.sequence, sequence);
                assert!(rustx_observation::bounded::bounded_bytes(witness, 16384).is_some());
                sequences.push(sequence);
            }
        }
        assert_eq!(sequences, (1..=146).collect::<Vec<_>>());
        assert!(!queue.has_unpublished());
        let empty = queue.drain();
        assert!(empty.is_empty());
        assert_eq!(empty.capacity(), 0);
    }

    #[test]
    fn current_journal_drain_reads_no_sql_with_or_without_new_commits() {
        use crate::runtime::identity::EventId;
        use rustx_session::Session;
        let conversation = ConversationId::new("conv_0f0e81d1-5a52-7c1e-9d38-0c9f3a7b2e44");
        let sqlite = Arc::new(Session::in_memory(conversation.clone()).unwrap());
        let store: Arc<rustx_session::Session> = sqlite.clone();
        let queue = Arc::new(PendingObservations::new());
        queue.bind_journal(&store, 0);
        assert_eq!(store.observe_journal(queue.clone()).unwrap(), 0);
        let commit = |ordinal: usize| {
            store
                .append_fixture_event(RuntimeEventEnvelope {
                    tool_occurrence: None,
                    observation: None,
                    event_id: EventId::new(format!("signal-{ordinal}")),
                    sequence: 0,
                    conversation_id: conversation.clone(),
                    attempt_id: Some(AttemptId::new("attempt-a")),
                    turn_id: None,
                    timestamp: chrono::DateTime::UNIX_EPOCH,
                    event: if ordinal == 0 {
                        RuntimeEvent::AttemptStarted {
                            attempt_id: AttemptId::new("attempt-a"),
                        }
                    } else {
                        RuntimeEvent::AttemptTimedOut {
                            attempt_id: AttemptId::new("attempt-a"),
                        }
                    },
                })
                .unwrap()
        };
        let signals = queue.source_signal_count();
        commit(0);
        assert_eq!(queue.source_signal_count(), signals + 1);
        sqlite.begin_query_work();
        assert_eq!(queue.drain().len(), 1);
        assert!(sqlite.finish_query_work().is_empty());
        sqlite.begin_query_work();
        assert!(queue.drain().is_empty());
        assert!(sqlite.finish_query_work().is_empty());
        commit(1);
        sqlite.begin_query_work();
        assert_eq!(queue.drain().len(), 1);
        assert!(sqlite.finish_query_work().is_empty());
    }

    fn subagent_snapshot(subagent_id: &str, revision: u64) -> SubagentSnapshot {
        SubagentSnapshot {
            ownership: rustx_events::types::SubagentOwnershipKind::Normal,
            parent_agent_id: crate::runtime::identity::AgentId::new("agent-parent"),
            subagent_id: SubagentId::new(subagent_id),
            child_agent_id: AgentId::new("agent-child"),
            child_conversation_id: crate::scripted_suites::common::identity::child_conversation_id(
                subagent_id,
            ),
            origin: rustx_events::runtime::subagent::AgentActivationOrigin::CreationTool {
                delivery: None,
                invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                    call_id: ToolCallId::new("call-1"),
                },
            },
            agent: "explore".to_owned(),
            definition_digest: "sha256:d1".to_owned(),
            profile_digest: "sha256:p1".to_owned(),
            workspace: std::path::PathBuf::from("<shared>"),
            state: SubagentState::Running,
            cancel_reason: None,
            detail: None,
            observation: SubagentObservation {
                revision,
                ..SubagentObservation::default()
            },
            profile: None,
            settlement: crate::runtime::subagent::SubagentSettlement::default(),
            started_at: chrono::Utc::now(),
        }
    }

    fn live_progress(call: &str, message: &str) -> ConversationObservation {
        ConversationObservation::ToolProgress {
            attempt_id: AttemptId::new("attempt-1"),
            tool_call_id: ToolCallId::new(call),
            tool_id: ToolId::new("tool-bash"),
            progress: ToolProgress {
                message: Some(message.to_owned()),
                ..ToolProgress::default()
            },
        }
    }

    #[test]
    fn t19_t20_native_progress_uses_retained_original_source_without_scanning_provider_id() {
        use crate::runtime::identity::EventId;
        use rustx_session::Session;
        use rustx_transcript::message::types::{
            AssistantContentBlock, AssistantMessageBlock, MessageBlock,
        };
        let conversation = ConversationId::new("conv_c8899c61-9925-71a2-b69d-b36bbca550c5");
        let store: Arc<rustx_session::Session> =
            Arc::new(Session::in_memory(conversation.clone()).unwrap());
        let attempt = AttemptId::new("attempt-original-source");
        let envelope = |event| RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: EventId::new(""),
            sequence: 0,
            conversation_id: conversation.clone(),
            attempt_id: Some(attempt.clone()),
            turn_id: None,
            timestamp: chrono::DateTime::UNIX_EPOCH,
            event,
        };
        store
            .append_fixture_event(envelope(RuntimeEvent::AttemptStarted {
                attempt_id: attempt.clone(),
            }))
            .unwrap();
        let call = ToolCallId::new("original-provider-id".repeat(65536));
        let message = crate::runtime::identity::MessageId::new("native-assistant");
        store
            .append_canonical_with_event(
                &MessageBlock::Assistant(AssistantMessageBlock {
                    aborted: false,
                    id: message.clone(),
                    content: vec![AssistantContentBlock::ToolCall(
                        rustx_transcript::tools::types::ToolCall {
                            id: call.clone(),
                            tool_id: ToolId::new("tool-echo"),
                            name: "echo".into(),
                            arguments: serde_json::json!({}),
                            arguments_error: None,
                        },
                    )],
                }),
                envelope(RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: message,
                }),
            )
            .unwrap();
        let started = store
            .append_fixture_event(envelope(RuntimeEvent::ToolExecutionStarted {
                tool_call_id: call.clone(),
                tool_id: ToolId::new("tool-echo"),
            }))
            .unwrap();
        let RuntimeEvent::ToolExecutionStarted {
            tool_call_id: original,
            ..
        } = &started.event
        else {
            panic!("native start")
        };
        assert_eq!(
            original.shared_source_token(),
            call.shared_source_token(),
            "the native append returns the original shared execution source"
        );
        let occurrence = started.tool_occurrence.as_ref().unwrap();
        let queue = PendingObservations::new();
        queue.bind_journal(&store, started.sequence);
        queue.tool_started(original, occurrence);
        let progress = |id| ConversationObservation::ToolProgress {
            attempt_id: attempt.clone(),
            tool_call_id: id,
            tool_id: ToolId::new("tool-echo"),
            progress: ToolProgress {
                message: Some("native progress".into()),
                ..ToolProgress::default()
            },
        };
        queue.push(progress(original.clone()));
        assert_eq!(queue.state.lock().unwrap().latest_progress.len(), 1);
        let detached = ToolCallId::new(call.as_str());
        queue.push(progress(detached));
        assert_eq!(
            queue.state.lock().unwrap().latest_progress.len(),
            1,
            "separately allocated text cannot replace original-source progress"
        );
        assert!(queue.state.lock().unwrap().fixture_progress.is_empty());
        queue.tool_retired(original, Some(occurrence));
        assert!(queue.state.lock().unwrap().latest_progress.is_empty());
        assert!(queue.state.lock().unwrap().progress_owners.is_empty());
    }

    #[test]
    fn activity_pushes_of_one_subagent_coalesce_to_the_latest() {
        let queue = PendingObservations::new();
        for revision in 1..=5 {
            queue.push(ConversationObservation::SubagentActivity(
                subagent_snapshot(
                    "conv_36524fd8-f674-7fc2-8125-06d01fee0e18-subagent-1",
                    revision,
                ),
            ));
        }
        assert_eq!(queue.queued(), 1, "the activity lane holds the latest only");
        let batches = queue.drain();
        let [ConversationObservation::ObservationBatch(drained)] = batches.as_slice() else {
            panic!("one complete observation batch: {batches:?}");
        };
        assert_eq!(drained.len(), 1);
        match &drained[0] {
            ConversationObservation::SubagentActivity(snapshot) => {
                assert_eq!(
                    snapshot.subagent_id,
                    SubagentId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18-subagent-1")
                );
                assert_eq!(snapshot.observation.revision, 5, "only the latest survives");
            }
            other => panic!("expected an activity observation, got {other:?}"),
        }
        assert_eq!(queue.queued(), 0);
    }

    #[test]
    fn reliable_updates_do_not_change_the_activity_backlog_bound() {
        let queue = PendingObservations::new();
        let id = "conv_36524fd8-f674-7fc2-8125-06d01fee0e18-subagent-1";
        queue.park();
        queue.push(ConversationObservation::SubagentLifecycle {
            agent: None,
            snapshot: subagent_snapshot(id, 1),
        });
        let baseline = queue.queued();
        queue.push(ConversationObservation::SubagentLifecycle {
            agent: None,
            snapshot: subagent_snapshot(id, 2),
        });
        for revision in 3..=202 {
            queue.push(ConversationObservation::SubagentActivity(
                subagent_snapshot(id, revision),
            ));
        }
        assert!(
            queue.queued() > baseline + 1,
            "reliable updates also remain pending"
        );
        assert_eq!(queue.queued_activity(), 1);
        assert!(queue.drain().is_empty(), "the consumer remains parked");
        queue.unpark();
        let batches = queue.drain();
        let [ConversationObservation::ObservationBatch(drained)] = batches.as_slice() else {
            panic!("one complete observation batch: {batches:?}");
        };
        assert!(matches!(drained.as_slice(), [
            ConversationObservation::SubagentLifecycle { snapshot: first, .. },
            ConversationObservation::SubagentLifecycle { snapshot: second, .. },
            ConversationObservation::SubagentActivity(activity),
        ] if first.observation.revision == 1 && second.observation.revision == 2
            && activity.observation.revision == 202));
    }

    #[test]
    fn t20_native_activity_head_and_offhead_metadata_have_finite_workset() {
        use rustx_session::Session;
        let queue = PendingObservations::new();
        let store: Arc<rustx_session::Session> = Arc::new(
            Session::in_memory(ConversationId::new(
                "conv_7d0e433c-438a-7d1c-8bf7-e3e68527161b",
            ))
            .unwrap(),
        );
        queue.bind_journal(&store, 0);
        queue.park();
        for total in 1..=1000 {
            queue.push(ConversationObservation::CollectionProof {
                owner: "agents",
                cut: crate::runtime::identity::ObservationCollectionCut {
                    generation: total,
                    total,
                },
                ordinal: Some(0),
                observation: Box::new(ConversationObservation::SubagentActivity(
                    subagent_snapshot(&format!("conv-1-subagent-{total}"), total),
                )),
            });
            assert!(queue.queued_activity() <= 32);
            assert_eq!(queue.queued_lifecycle_records(), 0);
        }
        for generation in 1001..=2000 {
            queue.push(ConversationObservation::CollectionProof {
                owner: "agents",
                cut: crate::runtime::identity::ObservationCollectionCut {
                    generation,
                    total: 1000,
                },
                ordinal: Some(999),
                observation: Box::new(ConversationObservation::SubagentActivity(
                    subagent_snapshot("conv-1-subagent-1", generation),
                )),
            });
            assert_eq!(queue.queued_activity(), 33);
        }
        queue.unpark();
        let mut drained = Vec::new();
        loop {
            let batch = queue.drain();
            if batch.is_empty() {
                break;
            }
            assert!(batch.len() <= 32, "one finite physical drain");
            drained.extend(batch);
        }
        assert_eq!(drained.len(), 33);
        assert_eq!(
            drained
                .iter()
                .filter(|observation| matches!(
                    observation,
                    ConversationObservation::CollectionProof {
                        cut: crate::runtime::identity::ObservationCollectionCut {
                            generation: 2000,
                            total: 1000
                        },
                        ordinal: Some(999),
                        ..
                    }
                ))
                .count(),
            1
        );
        assert!(queue.drain().is_empty());
    }

    #[test]
    fn activity_entries_coexist_per_subagent() {
        let queue = PendingObservations::new();
        for index in 1..=3 {
            let subagent_id = format!("conv-1-subagent-{index}");
            for revision in 1..=2 {
                queue.push(ConversationObservation::SubagentActivity(
                    subagent_snapshot(&subagent_id, revision),
                ));
            }
        }
        assert_eq!(queue.queued(), 3, "one entry per active subagent");
        let batches = queue.drain();
        let [ConversationObservation::ObservationBatch(drained)] = batches.as_slice() else {
            panic!("one complete observation batch: {batches:?}");
        };
        assert_eq!(drained.len(), 3);
        for (index, observation) in drained.iter().enumerate() {
            match observation {
                ConversationObservation::SubagentActivity(snapshot) => {
                    let expected = format!("conv-1-subagent-{}", index + 1);
                    assert_eq!(snapshot.subagent_id, SubagentId::new(&expected));
                    assert_eq!(snapshot.observation.revision, 2);
                }
                other => panic!("expected an activity observation, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_lifecycle_snapshot_evicts_the_queued_activity() {
        let queue = PendingObservations::new();
        queue.push(ConversationObservation::SubagentActivity(
            subagent_snapshot("conv_36524fd8-f674-7fc2-8125-06d01fee0e18-subagent-1", 3),
        ));
        queue.push(ConversationObservation::SubagentLifecycle {
            agent: None,
            snapshot: subagent_snapshot("conv_36524fd8-f674-7fc2-8125-06d01fee0e18-subagent-1", 4),
        });
        assert_eq!(
            queue.queued(),
            1,
            "the lifecycle push evicted the stale activity"
        );
        queue.push(ConversationObservation::SubagentActivity(
            subagent_snapshot("conv_36524fd8-f674-7fc2-8125-06d01fee0e18-subagent-1", 5),
        ));
        let batches = queue.drain();
        let [ConversationObservation::ObservationBatch(drained)] = batches.as_slice() else {
            panic!("one complete observation batch: {batches:?}");
        };
        assert_eq!(drained.len(), 2);
        match (&drained[0], &drained[1]) {
            (
                ConversationObservation::SubagentLifecycle {
                    snapshot: lifecycle,
                    ..
                },
                ConversationObservation::SubagentActivity(activity),
            ) => {
                assert_eq!(lifecycle.observation.revision, 4);
                assert_eq!(activity.observation.revision, 5);
            }
            other => panic!("expected lifecycle then activity, got {other:?}"),
        }
    }

    #[test]
    fn a_parked_queue_coalesces_and_unpark_releases_the_backlog() {
        let queue = PendingObservations::new();
        queue.park();
        for revision in 1..=4 {
            queue.push(ConversationObservation::SubagentActivity(
                subagent_snapshot(
                    "conv_36524fd8-f674-7fc2-8125-06d01fee0e18-subagent-1",
                    revision,
                ),
            ));
        }
        queue.push(ConversationObservation::Shutdown);
        assert!(queue.drain().is_empty(), "parked: the worker folds nothing");
        assert_eq!(queue.queued(), 2, "the backlog accumulated coalesced");
        queue.unpark();
        let batches = queue.drain();
        let [ConversationObservation::ObservationBatch(drained)] = batches.as_slice() else {
            panic!("one complete observation batch: {batches:?}");
        };
        assert_eq!(drained.len(), 2);
        assert!(matches!(drained[0], ConversationObservation::Shutdown));
        match &drained[1] {
            ConversationObservation::SubagentActivity(snapshot) => {
                assert_eq!(snapshot.observation.revision, 4);
            }
            other => panic!("expected the coalesced activity, got {other:?}"),
        }
    }

    #[test]
    fn close_clears_both_lanes_terminally() {
        let queue = PendingObservations::new();
        queue.push(ConversationObservation::Shutdown);
        queue.push(ConversationObservation::SubagentActivity(
            subagent_snapshot("conv_36524fd8-f674-7fc2-8125-06d01fee0e18-subagent-1", 1),
        ));
        queue.close();
        assert_eq!(queue.queued(), 0);
        queue.push(ConversationObservation::SubagentActivity(
            subagent_snapshot("conv_36524fd8-f674-7fc2-8125-06d01fee0e18-subagent-1", 2),
        ));
        assert_eq!(queue.queued(), 0, "a closed queue accepts nothing");
        assert!(queue.is_closed());
    }

    #[test]
    fn live_progress_reports_of_one_call_coalesce_to_the_latest() {
        let queue = PendingObservations::new();
        queue.push(ConversationObservation::Shutdown);
        queue.push(live_progress("call-1", "first"));
        queue.push(live_progress("call-1", "second"));
        queue.push(live_progress("call-1", "third"));
        assert_eq!(queue.queued(), 2, "the progress lane holds the latest only");
        let batches = queue.drain();
        let [ConversationObservation::ObservationBatch(drained)] = batches.as_slice() else {
            panic!("one complete observation batch: {batches:?}");
        };
        assert_eq!(drained.len(), 2);
        assert!(matches!(drained[0], ConversationObservation::Shutdown));
        match &drained[1] {
            ConversationObservation::ToolProgress {
                tool_call_id,
                progress,
                ..
            } => {
                assert_eq!(*tool_call_id, ToolCallId::new("call-1"));
                assert_eq!(progress.message.as_deref(), Some("third"));
            }
            other => panic!("expected the coalesced live progress, got {other:?}"),
        }
    }

    #[test]
    fn a_tool_settlement_fact_evicts_the_pending_live_progress() {
        let queue = PendingObservations::new();
        queue.push(live_progress("call-1", "halfway"));
        queue.push(ConversationObservation::Event {
            attempt_id: AttemptId::new("attempt-1"),
            event: RuntimeEvent::ToolExecutionCompleted {
                tool_call_id: ToolCallId::new("call-1"),
                tool_id: ToolId::new("tool-bash"),
                result: rustx_transcript::tools::types::ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: rustx_transcript::tools::types::ToolExecutionStatus::Success,
                    content: Vec::new(),
                    duration_ms: 1,
                    exit_code: None,
                    artifacts: Vec::new(),
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                }
                .into(),
            },
        });
        assert_eq!(queue.queued(), 1, "the settlement evicted the live report");
        let batches = queue.drain();
        let [ConversationObservation::ObservationBatch(drained)] = batches.as_slice() else {
            panic!("one complete observation batch: {batches:?}");
        };
        assert_eq!(drained.len(), 1);
        assert!(
            matches!(
                drained[0],
                ConversationObservation::Event {
                    event: RuntimeEvent::ToolExecutionCompleted { .. },
                    ..
                }
            ),
            "only the reliable settlement fact folds"
        );
    }
}

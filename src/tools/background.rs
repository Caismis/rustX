//! The conversation-owned background execution registry.
//!
//! One conversation owns one authoritative background registry. It exists
//! outside any `AgentExecution`: an attempt receives/clones a handle to it,
//! but detached task handles and records are never owned by a single
//! attempt. The registry is the authoritative state machine of every
//! background execution — never messages, never Agent Status text, never
//! Event Journal text — and it makes cross-conversation access structurally
//! impossible: there is no process-global execution lookup table, and every
//! operation is scoped to the registry's conversation.
//!
//! # Dispatch ownership commit
//!
//! Background dispatch is two-stage. [`ConversationBackgroundRegistry::prepare_dispatch`]
//! validates the invocation, allocates the deterministic `exec_N`
//! [`ToolExecutionId`], creates a private prepared record with its own
//! cancellation resources, and spawns the runner behind a start/commit gate
//! (the runner cannot begin before the gate is released). [`ConversationBackgroundRegistry::commit_dispatch_owned`]
//! is the one deterministic linearization point of background ownership:
//! the registry synchronization boundary is acquired first, the activation
//! gate and the final attempt-cancellation observation happen at that same
//! protected boundary, and only then does the commit happen:
//!
//! - the owning conversation runtime is inactive (Issue #61): the commit is
//!   refused with [`BackgroundDispatchError::ConversationInactive`] and the
//!   prepared dispatch rolls back completely — no published record, no
//!   accepted result, the runner never begins. Once a `ConversationToolRuntime`
//!   is claimed by a `ConversationRuntime`, new background ownership commits
//!   cannot begin before `ConversationRuntime::activate`;
//! - attempt cancellation observable at the boundary: the prepared dispatch
//!   rolls back completely under the same boundary — no published record,
//!   no accepted result, the runner is aborted and never begins;
//! - conversation ownership wins: the record is published as `Starting`,
//!   ownership transfers exactly once, the accepted result is produced, and
//!   a later attempt cancellation can never reclaim the detached execution.
//!
//! There is no unchecked window between the deciding observations and the
//! prepared→owned registry transition. Bash handoff uses the same ownership
//! commit for an already-started foreground process. A refusal leaves that
//! operation in its private stage so the foreground owner can settle it.
//!
//! # Background live output (Issue #86)
//!
//! Every accepted background execution owns a stable read-only live-output
//! locator in the conversation's managed tool-output store
//! (`e-<16 hex>.output`). This is an asynchronous execution observation
//! channel, NOT context-overflow storage: the file is allocated by
//! [`ConversationBackgroundRegistry::prepare_dispatch`], strictly before
//! the ownership commit, so the accepted result can advertise the absolute
//! path (`output_path`) with Read/Grep continuation guidance only because
//! the path already exists. A failed allocation refuses the dispatch
//! ([`BackgroundDispatchError::Output`]); a rolled-back dispatch discards
//! the file. Streaming executors (Bash) append decoded UTF-8 text from the
//! first byte on, so the model can Read/Grep the output while the
//! execution runs. MCP and Python do not need to fabricate streaming bytes:
//! after their logical result is known, their Tool Plane normalization writes
//! the complete deterministic representation to this same sink before the
//! executor future returns. Terminal settlement then reuses the exact path;
//! no `r-<16 hex>.txt` is allocated for an accepted background result,
//! regardless of origin or result size. The locator is ordinary textual
//! metadata in both messages, never a `File` modality, and the terminal
//! canonical message stays bounded while structurally retaining the locator
//! and its continuation guidance.
//!
//! The write/settlement order is part of this ownership contract:
//! dispatch allocation precedes accepted publication; origin normalization
//! owns the sink until its executor future resolves; the runner calls
//! `settle_terminal` only after that resolution; and the registry's terminal
//! candidate/publication transition is the final structural winner. Thus no
//! origin-owned writer remains that could mutate the settled output path after
//! terminal settlement.
//!
//! # Conversation runtime ownership transfer
//!
//! A standalone `ConversationToolRuntime` may be claimed by a
//! `ConversationRuntime` only while its background plane is **pristine**,
//! and the claim shares the one registry synchronization boundary with
//! `commit_dispatch_owned` (see
//! `ConversationBackgroundRegistry::claim_conversation_runtime_inactive`):
//!
//! ```text
//! standalone ConversationToolRuntime
//!         |
//!         |  conversation-runtime ownership transfer
//!         |  (one registry critical section)
//!         |    1. require no prepared dispatch and no committed record
//!         |    2. claim the coordinator binding
//!         |    3. bind the mailbox runtime-owned with the shared
//!         |       Inactive lifecycle
//!         v
//! ConversationRuntime-owned / inactive
//!         |
//!         |  from this point:
//!         |    background commit -> BackgroundDispatchError::ConversationInactive
//!         v
//! ConversationRuntime::activate()   (the shared lifecycle Inactive -> Running)
//! ```
//!
//! Either a standalone background commit wins the section first (the claim
//! is then refused typed because the registry is no longer pristine), or
//! the transfer wins first (a later commit is refused
//! `ConversationInactive`). A `ConversationRuntime` can therefore never
//! adopt committed or staged background work, and the inactive phase can
//! never inherit a detached semantic transition. There is no adoption
//! protocol: a tool runtime that already owns background work simply
//! cannot become the inactive semantic base of a conversation runtime.
//!
//! # Cancellation-vs-completion race
//!
//! The first registry transition that commits either terminal completion or
//! cancellation intent wins the race. If completion (any terminal state)
//! commits first, a later cancel is an idempotent no-op returning the
//! terminal snapshot. If cancellation intent commits first
//! (`Starting`/`Running` → `Cancelling`), `Cancelling` is **non-terminal**:
//! it records that the cancellation request committed, retains the
//! cancellation reason, and leaves terminal certainty pending until the
//! executor returns.
//!
//! Cancellation intent owns the cancellation-request fact and its reason;
//! the executor owns the physical terminal outcome. A cancellation
//! **request** is not a confirmed cancellation: the registry never claims a
//! stronger external outcome than the executor proved. When the executor
//! returns under `Cancelling`, its proven settlement decides the terminal
//! state — an executor-proven [`ToolExecutionStatus::Cancelled`] settles as
//! `Cancelled` with the retained registry reason and the phase selected from
//! the registry's start frontier, while an executor that raced past the request and proved success
//! settles as `Succeeded`, a known failure as `Failed`, a proven deadline
//! settlement as `TimedOut`, and an executor
//! [`ToolExecutionStatus::OutcomeUnknown`] (for example an unconfirmed
//! remote termination after the cancellation request) as `OutcomeUnknown`.
//! No executor-proven outcome is ever rewritten to `Cancelled` merely
//! because the cancellation request won earlier, and an unknown outcome is
//! never collapsed into `Failed`.
//!
//! # Terminal inbound publication
//!
//! Every successfully dispatched background execution reaches exactly one
//! terminal registry state, and a terminal transition claims at most one
//! runtime inbound notification: a timestamped
//! [`UserMessageBlock`] with
//! [`UserSource::Runtime`] through the owning
//! [`ConversationInboundMailbox`]. The durable terminal inbound obtains
//! ownership **before** the record becomes terminal (Issue #63, Finding 3):
//! `finish` durably accepts the notification first and only then commits the
//! terminal lifecycle. A durable acceptance failure keeps the record
//! non-terminal and records the failure, so an observable terminal settlement
//! always implies the terminal inbound already committed durably.
//!
//! # Terminal settlement ownership (Issue #63)
//!
//! Once a background executor has returned, the registry owns settlement
//! until exactly one stable outcome exists. Retaining the terminal candidate
//! is not enough for runtime-owned work — the runner task itself drives the
//! production settlement continuation, so no runtime-owned execution can
//! leave its production settlement path without terminal publication or an
//! explicit degraded outcome from its owning `ConversationRuntime`:
//!
//! ```text
//! executor returns
//!     -> finish(): durable publication attempt #1
//!         -> success: commit the terminal lifecycle
//!         -> failure: retain the candidate as PublishingTerminal
//!     -> registry-owned bounded retry (attempt #2, same deterministic
//!        `background-terminal:{execution_id}` correlation, exactly-once
//!        even when attempt #1 committed but observed an error)
//!         -> success: commit the terminal lifecycle
//!         -> failure: report the exhausted budget to the owning
//!           ConversationRuntime through the narrow
//!           [`BackgroundDurabilityFailureSink`] seam while the candidate
//!           stays retained and observable
//! ```
//!
//! A standalone registry that has never been claimed by a
//! `ConversationRuntime` has no durability-health owner; after its bounded
//! budget is exhausted it may therefore retain an observable
//! `PublishingTerminal` candidate without a runtime degradation sink.
//!
//! The budget is exactly two publication attempts driven synchronously by
//! the runner: no sleep, no hot loop, no process-global worker, and no
//! generic retry framework.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

use crate::events::{RuntimeEvent, RuntimeEventEnvelope, RuntimeEventSink};
use crate::message::content::TextBlock;
use crate::message::types::{InboundKind, UserContentBlock, UserMessageBlock, UserSource};
use crate::runtime::RuntimeClock;
use crate::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
use crate::runtime::identity::{
    AgentId, ConversationId, EventId, JobId, MessageId, ToolExecutionId, ToolId,
};
use crate::runtime::inbound::ConversationInboundMailbox;
use crate::runtime::types::{
    CancellationReason, ConversationLifecycle, DurabilityCommitGuard, DurabilityGate,
    OwnershipCommitRefused,
};
use serde::Serialize;

use crate::tools::artifacts::ArtifactStore;
use crate::tools::environment::ToolEnvironment;
#[cfg(any(test, feature = "test-support"))]
use crate::tools::executor::ToolExecutor;
use crate::tools::executor::{ProgressReporter, ToolExecutionContext};
use crate::tools::limits::bound_tool_progress;
use crate::tools::mcp::McpRuntimeLeaseSet;
use crate::tools::native::BashCaptureOwner;
use crate::tools::types::{
    ToolCancellationPhase, ToolExecutionResult, ToolExecutionStatus, ToolInvocation,
    ToolInvocationId, ToolInvocationMode, ToolProgress, ToolResultContent,
};
use crate::tools::workspace::Workspace;

mod jobs;
pub use jobs::JobControlError;

/// The **default** cancellation reason of conversation-owned background
/// cancellation.
///
/// Direct control-path cancellation (`job_kill` or
/// [`ConversationBackgroundRegistry::cancel`]) is a user-requested control
/// action and therefore defaults to this reason. It is not the only possible
/// reason: runtime drain (M9c) requests cancellation of every owned execution
/// through [`ConversationBackgroundRegistry::cancel_with_reason`] with
/// [`CancellationReason::RuntimeShutdown`].
///
/// The authoritative cause store is the record's `cancel_reason`, committed
/// once at the `Starting|Running -> Cancelling` transition and never
/// rewritten, so the first winning reason is absorbing. When the executor
/// proves physical cancellation settlement, the registry canonicalizes the
/// final terminal result from that stored reason, so the registry winner and
/// the stored result can never disagree. The stored reason never
/// manufactures a cancellation the executor did not prove.
const BACKGROUND_CANCEL_REASON: CancellationReason = CancellationReason::UserRequested;

const PRIVATE_PROMOTION_TAIL_BUDGET: std::time::Duration = std::time::Duration::from_millis(500);

/// The public lifecycle of one background execution.
///
/// Terminal states are absorbing. The allowed public transitions are:
///
/// ```text
/// Starting  → Running
/// Starting  → Cancelling
/// Starting  → Succeeded / Failed / Denied / Cancelled / TimedOut / OutcomeUnknown
/// Running   → Cancelling
/// Running   → Succeeded / Failed / Denied / Cancelled / TimedOut / OutcomeUnknown
/// Starting / Running / Cancelling → PublishingTerminal
/// Cancelling → Succeeded / Failed / Denied / Cancelled / TimedOut / OutcomeUnknown
/// PublishingTerminal → Succeeded / Failed / Denied / Cancelled / TimedOut / OutcomeUnknown
/// ```
///
/// The terminal vocabulary claims only facts the executor proved: `Failed`
/// is a *known* failure, `Denied` is policy/approval refusal (not `Failed`),
/// `TimedOut` is a proven deadline settlement, and
/// `OutcomeUnknown` means the executor could not prove the external outcome
/// at all. A terminal lifecycle never claims a stronger external outcome
/// than the canonical [`ToolExecutionStatus`] of the stored result proves —
/// in particular an unknown outcome is never labelled `Failed`, and a
/// cancellation request that could not be confirmed physically never
/// becomes `Cancelled`.
///
/// [`BackgroundLifecycle::PublishingTerminal`] is the honest non-terminal
/// state in which the executor has returned its terminal candidate and the
/// registry now owns durable terminal publication; it is never `Running`:
/// the executor has returned and the runner now owns the durable settlement
/// continuation, retaining the settlement candidate until publication
/// reaches a terminal outcome. An internal unpublished prepared
/// state implements dispatch atomicity but never leaks as an accepted
/// execution.
pub use rustx_types::tools::background::*;

/// Borrowed read evidence from the native Job owner, with no copied result body.
#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct BackgroundObservationValue<'a> {
    pub bash: Option<&'a crate::tools::types::BashPresentation>,
    pub job_id: &'a ToolExecutionId,
    pub handle: JobId,
    pub tool_id: &'a ToolId,
    pub tool_name: &'a str,
    pub state: BackgroundLifecycle,
    pub progress: Option<&'a ToolProgress>,
    pub result: Option<&'a ToolExecutionResult>,
}
#[derive(Clone)]
pub(crate) struct BackgroundObservationSource {
    layout: rustx_durable::read_layout::ObservationLayoutCache,
    bash: Option<Arc<crate::tools::types::BashPresentation>>,
    job_id: ToolExecutionId,
    handle: JobId,
    tool_id: Arc<ToolId>,
    tool_name: Arc<str>,
    state: BackgroundLifecycle,
    progress: Option<ToolProgress>,
    result: Option<Arc<ToolExecutionResult>>,
}
impl BackgroundObservationSource {
    pub(crate) fn direct_text(&self, path: &[String]) -> Option<&str> {
        match path {
            [field] if field == "tool_name" => Some(&self.tool_name),
            [field] if field == "tool_id" => Some(self.tool_id.as_str()),
            [field] if field == "job_id" => Some(self.job_id.as_str()),
            [field, key] if field == "bash" && key == "command" => {
                self.bash.as_ref().map(|bash| bash.command.as_str())
            }
            [field, key] if field == "bash" && key == "description" => {
                self.bash.as_ref()?.description.as_deref()
            }
            [field, key] if field == "progress" && key == "message" => {
                self.progress.as_ref()?.message.as_deref()
            }
            [field, kind, key] if field == "result" && kind == "status" => {
                match (&self.result.as_ref()?.status, key.as_str()) {
                    (crate::tools::types::ToolExecutionStatus::Failed { error }, "error") => {
                        Some(error)
                    }
                    (crate::tools::types::ToolExecutionStatus::Denied { reason }, "reason") => {
                        Some(reason)
                    }
                    (
                        crate::tools::types::ToolExecutionStatus::OutcomeUnknown { detail },
                        "detail",
                    ) => Some(detail),
                    _ => None,
                }
            }
            [field, content, ordinal, key]
                if field == "result" && content == "content" && key == "text" =>
            {
                let ordinal = ordinal
                    .strip_prefix('@')
                    .unwrap_or(ordinal)
                    .parse::<usize>()
                    .ok()?;
                if let crate::tools::types::ToolResultContent::Text(text) =
                    self.result.as_ref()?.content.get(ordinal)?
                {
                    Some(&text.text)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    pub(crate) fn indexed(
        &self,
    ) -> Result<&rustx_durable::read_layout::SeekableObservationSource, &'static str> {
        self.layout
            .get_or_init(|| {
                self.with_value(|value| {
                    rustx_durable::read_layout::SeekableObservationSource::new(value)
                })
            })
            .as_ref()
            .map_err(|error| *error)
    }

    pub(crate) fn with_value<R>(
        &self,
        read: impl FnOnce(&BackgroundObservationValue<'_>) -> R,
    ) -> R {
        read(&BackgroundObservationValue {
            bash: self.bash.as_deref(),
            job_id: &self.job_id,
            handle: self.handle,
            tool_id: &self.tool_id,
            tool_name: &self.tool_name,
            state: self.state,
            progress: self.progress.as_ref(),
            result: self.result.as_deref(),
        })
    }
}
fn observation_source_of(record: &BackgroundRecord) -> BackgroundObservationSource {
    BackgroundObservationSource {
        layout: record.observation_layout.clone(),
        bash: record.bash.clone(),
        job_id: record.execution_id.clone(),
        handle: record.job_id.expect("published Job has a handle"),
        tool_id: record.tool_id.clone(),
        tool_name: record.tool_name.clone(),
        state: record.lifecycle,
        progress: record.progress.clone(),
        result: record.result.clone(),
    }
}
/// Maximum number of Jobs returned on one discovery page.
pub const MAX_JOB_LIST_LIMIT: usize = 64;

/// Why observation of one immutable Job ended without a durable terminal result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundWaitError {
    /// This registry never owned the requested Job.
    UnknownJob,
    /// The owner exhausted publication and relinquished all remaining callbacks.
    /// The retained candidate is not a canonical terminal result.
    PublicationAbandoned,
}

/// The background execution domain's own bounded discovery read model
/// (Issue #180).
///
/// This type is owned by the background domain because everything in it is
/// a background-domain fact: which detached executions the registry still
/// knows, the registry's own authoritative newest-first allocation order,
/// which of them match the requested lifecycle filter under
/// [`BackgroundLifecycle::is_active`], and how many matched. Nothing here
/// is a model-facing concern, and the domain deliberately does **not**
/// depend on the model-facing `execution` control plane that consumes it:
/// the consumer knows the producer, never the other way round.
///
/// `snapshots` carries at most the caller's requested number of
/// authoritative snapshots, most recently allocated first, and `matched`
/// reports how many records matched the filter *before* that bound was
/// applied. Reporting `matched` separately is what keeps truncation honest:
/// a consumer can always tell a complete listing from a bounded prefix
/// without the registry ever materializing the whole set.
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundExecutionListing {
    /// At most the requested number of authoritative snapshots, in the
    /// registry's newest-first authoritative order.
    pub snapshots: Vec<BackgroundExecutionSnapshot>,
    /// How many records matched the filter in total, before the bound.
    pub matched: usize,
    /// The enforced materialization bound.
    pub limit: usize,
    /// How many Jobs are present in `snapshots`.
    pub returned: usize,
    /// Whether older matching Jobs remain after this page.
    pub truncated: bool,
    /// Opaque continuation for the same registry and filter.
    pub next_cursor: Option<String>,
}

/// Records are append-only. The exclusive admission index is a stable key
/// even when a new Job becomes the head. No per-reader history is retained.
#[derive(serde::Serialize, serde::Deserialize, Hash)]
struct JobListCut {
    before: usize,
    terminal_count: usize,
    matched: usize,
}

impl JobListCut {
    fn tag(&self, state: &BackgroundRegistryState, active_only: bool) -> u64 {
        use std::hash::BuildHasher;
        // A fresh key per conversation registry also invalidates cursors on reopen.
        state.listing_key.hash_one((active_only, self))
    }

    fn encode(&self, state: &BackgroundRegistryState, active_only: bool) -> String {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        let bytes = rmp_serde::to_vec(&(self, self.tag(state, active_only)))
            .expect("Job list cursor contains only integers");
        URL_SAFE_NO_PAD.encode(bytes)
    }

    fn decode(cursor: &str, state: &BackgroundRegistryState, active_only: bool) -> Option<Self> {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        // Two MessagePack array headers and four at-most-nine-byte integers.
        let mut bytes = [0; 38];
        let len = URL_SAFE_NO_PAD.decode_slice(cursor, &mut bytes).ok()?;
        let (cut, tag): (Self, u64) = rmp_serde::from_slice(&bytes[..len]).ok()?;
        (cut.before <= state.records.len()
            && tag == cut.tag(state, active_only)
            && cut.encode(state, active_only) == cursor)
            .then_some(cut)
    }

    fn page(
        mut self,
        state: &BackgroundRegistryState,
        active_only: bool,
        limit: usize,
    ) -> BackgroundExecutionListing {
        let mut matching = state.records[..self.before]
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, record)| {
                !active_only
                    || record
                        .terminal_order
                        .is_none_or(|order| order > self.terminal_count)
            });
        let mut snapshots = Vec::with_capacity(limit);
        for (index, record) in matching.by_ref().take(limit) {
            self.before = index;
            snapshots.push(snapshot_of(record));
        }
        let next_cursor = matching.next().map(|_| self.encode(state, active_only));
        BackgroundExecutionListing {
            returned: snapshots.len(),
            truncated: next_cursor.is_some(),
            next_cursor,
            snapshots,
            matched: self.matched,
            limit,
        }
    }
}

/// The outcome of a committed background dispatch.
#[derive(Debug, Clone, PartialEq)]
pub enum BackgroundDispatchOutcome {
    /// Conversation ownership committed: the execution is detached and the
    /// accepted attempt-facing result is produced. The accepted result is
    /// the result of the model-issued tool call, not the final result of the
    /// detached execution.
    Accepted {
        /// The allocated runtime execution identity.
        execution_id: ToolExecutionId,
        /// The Session-wide model-facing handle committed with ownership.
        job_id: JobId,
        /// The accepted result: bounded content identifying
        /// `execution_id`, `state`, and the tool.
        result: ToolExecutionResult,
    },
    /// A staged foreground process finished at the handoff boundary.
    ForegroundFinished(ToolExecutionResult),
    /// Attempt cancellation won before the ownership commit: the prepared
    /// dispatch was rolled back, no execution is detached, and no accepted
    /// result exists.
    RolledBack,
}

/// A background dispatch failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackgroundDispatchError {
    /// The invocation is not a background invocation.
    NotBackgroundInvocation,
    /// An autonomous Goal admission owns the idle frontier. No Job was
    /// admitted. A private Bash process keeps its foreground owner.
    GoalAdmissionInProgress,
    /// The conversation mailbox of this registry is bound to a
    /// `ConversationRuntime` that has not been activated yet (Issue #61).
    ///
    /// A new background ownership commit cannot begin before the owning
    /// conversation runtime activates: the prepared dispatch is rolled
    /// back completely — no published record, no accepted result, and the
    /// runner never begins. The conversation-bound instance follows the
    /// runtime lifecycle; only a standalone (unclaimed) registry commits
    /// unconditionally.
    ConversationInactive {
        /// The conversation whose runtime has not been activated.
        conversation_id: ConversationId,
    },
    /// The durable background-ownership fact could not be committed, so the
    /// detached execution must not begin (Issue #12, M9a).
    ///
    /// The prepared dispatch rolls back completely: the runner is aborted
    /// before its start gate is released, no record is published, and no
    /// external side effect exists. A restart therefore never has to reason
    /// about an execution the durable authority never recorded.
    Durable {
        /// The bounded durable failure diagnostic.
        detail: String,
    },
    /// The owning conversation runtime's durable authority is in the
    /// explicit `DurabilityFailed` state (Issue #63): no new
    /// conversation-owned durable semantic ownership commit may begin until
    /// the runtime is reconstructed. The prepared dispatch rolls back
    /// completely — no record, no runner start, no durable fact.
    DurabilityFailed {
        /// The owning runtime's bounded failure diagnostic.
        detail: String,
    },
    /// An internal dispatch failure.
    Internal(String),
    /// The live-output file of the background execution could not be
    /// allocated, so the dispatch must not commit: an accepted background
    /// execution with an invalid output locator must never exist
    /// (Issue #86). The prepared dispatch rolls back completely — no
    /// published record, no accepted result, no orphan output file, and
    /// the runner never begins.
    Output {
        /// The bounded allocation failure diagnostic.
        detail: String,
    },
}

impl core::fmt::Display for BackgroundDispatchError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NotBackgroundInvocation => write!(
                f,
                "only background invocations can be dispatched to the background registry"
            ),
            Self::GoalAdmissionInProgress => write!(
                f,
                "an autonomous Goal admission owns the idle frontier and deferred background ownership"
            ),
            Self::ConversationInactive { conversation_id } => write!(
                f,
                "conversation {conversation_id} is not activated; a new background ownership commit cannot begin before the owning conversation runtime activates"
            ),
            Self::Durable { detail } => write!(
                f,
                "the durable background ownership fact could not be committed, so no detached execution was started: {detail}"
            ),
            Self::DurabilityFailed { detail } => write!(
                f,
                "the conversation runtime's durable authority has failed; no new background ownership may begin: {detail}"
            ),
            Self::Internal(message) => write!(f, "background dispatch failed: {message}"),
            Self::Output { detail } => write!(
                f,
                "the live-output file of the background execution could not be allocated, so no \
                 detached execution was started: {detail}"
            ),
        }
    }
}

impl std::error::Error for BackgroundDispatchError {}

/// A prepared but not yet committed background dispatch.
///
/// Between [`ConversationBackgroundRegistry::prepare_dispatch`] and
/// [`ConversationBackgroundRegistry::commit_dispatch_owned`] the runner is parked
/// behind its start gate and the dispatch is private. Dropping the prepared
/// dispatch without committing rolls it back: the runner is aborted and no
/// detached execution exists.
#[derive(Debug)]
pub struct PreparedBackgroundDispatch {
    registry: ConversationBackgroundRegistry,
    execution_id: ToolExecutionId,
    committed: bool,
}

impl Drop for PreparedBackgroundDispatch {
    fn drop(&mut self) {
        if !self.committed {
            self.registry.rollback_prepared(&self.execution_id);
        }
    }
}

struct BashPromotion {
    budget: std::time::Duration,
    output: Option<(String, bool)>,
}

enum BackgroundOwnershipTransfer {
    Parked(Box<PreparedBackgroundDispatch>),
    Handoff(ToolExecutionId, BashPromotion),
}

/// A Bash process running before any background job is visible.
pub(crate) struct PrivateBashStage {
    registry: ConversationBackgroundRegistry,
    execution_id: ToolExecutionId,
    dispatch: PreparedBackgroundDispatch,
    progress_rx: tokio::sync::mpsc::Receiver<ToolProgress>,
    settled: Arc<Notify>,
    bash_capture: Option<Arc<BashCaptureOwner>>,
}

impl PrivateBashStage {
    pub(crate) fn cancel(&self, reason: CancellationReason) {
        let mut state = self.registry.state();
        if let Some(prepared) = state.prepared.get_mut(&self.execution_id) {
            prepared.record.cancel_reason.get_or_insert(reason);
            prepared.record.cancellation.cancel();
        }
    }

    pub(crate) async fn wait_event(&mut self) -> Option<ToolProgress> {
        if let Ok(progress) = self.progress_rx.try_recv() {
            return Some(progress);
        }
        tokio::select! {
            biased;
            progress = self.progress_rx.recv() => progress,
            () = self.settled.notified() => {
                self.progress_rx.try_recv().ok()
            }
        }
    }

    pub(crate) fn take_result(&self) -> Option<ToolExecutionResult> {
        let mut state = self.registry.state();
        state
            .prepared
            .get_mut(&self.execution_id)
            .and_then(|prepared| prepared.private_result.take())
    }

    pub(crate) fn take_progress(&mut self) -> Option<ToolProgress> {
        self.progress_rx.try_recv().ok()
    }

    /// Drops the private stage without publishing a job or a terminal inbound.
    pub(crate) fn release_finished(mut self, result: ToolExecutionResult) -> ToolExecutionResult {
        self.registry.state().prepared.remove(&self.execution_id);
        self.dispatch.committed = true;
        self.registry.notify_state_change();
        self.registry.resources.mailbox.wake().notify_one();
        self.registry.finish_private_output(
            &self.execution_id,
            result,
            self.bash_capture.as_deref(),
        )
    }

    pub(crate) async fn adopt(
        &mut self,
        cancellation: &CancellationSignal,
        budget: std::time::Duration,
    ) -> Result<BackgroundDispatchOutcome, BackgroundDispatchError> {
        // Bound the wait for the optional preview while letting any in-flight
        // data exchange drain normally.
        let output = tokio::select! {
            biased;
            () = cancellation.cancelled() => None,
            preview = self.promotion_preview() => preview,
            () = tokio::time::sleep(PRIVATE_PROMOTION_TAIL_BUDGET) => None,
        };
        let outcome = self
            .registry
            .commit_ownership(
                BackgroundOwnershipTransfer::Handoff(
                    self.execution_id.clone(),
                    BashPromotion { budget, output },
                ),
                cancellation,
            )
            .await;
        if matches!(
            outcome,
            Ok(BackgroundDispatchOutcome::Accepted { .. }
                | BackgroundDispatchOutcome::ForegroundFinished(_))
        ) {
            self.dispatch.committed = true;
        }
        outcome
    }

    async fn promotion_preview(&self) -> Option<(String, bool)> {
        if let Some(capture) = &self.bash_capture {
            return capture
                .live_output_tail(self.registry.conversation_id())
                .await;
        }
        #[cfg(test)]
        {
            let output = self.registry.resources.tool_output.clone();
            let id = self.execution_id.clone();
            tokio::task::spawn_blocking(move || output.live_tail(&id))
                .await
                .ok()
                .and_then(Result::ok)
        }
        #[cfg(not(test))]
        None
    }
}

/// A failure of the `ConversationToolRuntime -> ConversationRuntime`
/// ownership transfer.
///
/// See [`ConversationBackgroundRegistry::claim_conversation_runtime_inactive`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BackgroundOwnershipClaimError {
    /// The identity is already bound to a conversation runtime.
    AlreadyClaimed,
    /// The background plane is not pristine: it already holds a prepared
    /// dispatch or a committed execution record.
    NotQuiescent,
}

/// The execution resources of the conversation background registry.
#[derive(Clone)]
pub struct BackgroundResources {
    /// The owning conversation inbound mailbox for terminal notifications.
    pub mailbox: ConversationInboundMailbox,
    /// The conversation workspace for detached executors.
    pub workspace: Workspace,
    /// The conversation artifact store for detached executors.
    pub artifacts: ArtifactStore,
    /// The conversation managed tool-output store: the registry allocates
    /// the live-output file of every dispatch here, and detached executors
    /// stream output into it.
    pub tool_output: crate::tools::managed_output::ManagedToolOutput,
    /// The runtime clock stamping terminal inbound messages.
    pub clock: Arc<dyn RuntimeClock>,
    /// The narrow non-durable execution-fact sink, when attached.
    pub event_sink: Option<Arc<dyn RuntimeEventSink>>,
}

/// The per-execution publication state of the terminal inbound message.
///
/// The durable terminal inbound must obtain ownership **before** the record
/// becomes terminal (Issue #63, Finding 3): `finish` durably accepts the
/// terminal notification first and only then commits the terminal lifecycle
/// with `Published`. A durable acceptance failure keeps the record
/// non-terminal and records `Failed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotificationState {
    Pending,
    Published,
    Failed,
}

/// One published background record.
struct BackgroundRecord {
    /// One-based publication order. Terminal states are absorbing, so this
    /// single ordinal suffices to reconstruct activity at any earlier cut.
    terminal_order: Option<usize>,
    observation_layout: rustx_durable::read_layout::ObservationLayoutCache,
    bash: Option<Arc<crate::tools::types::BashPresentation>>,
    client_output: Option<std::path::PathBuf>,
    /// Absorbing logical start frontier, owned by `mark_running`.
    executor_started: bool,
    execution_id: ToolExecutionId,
    /// Assigned by the durable ownership commit; absent only while prepared.
    job_id: Option<JobId>,
    invocation_id: ToolInvocationId,
    /// Native process settlement is still unproven. Keep custody and the
    /// original outcome private until the Client confirms containment.
    unconfirmed: Option<Arc<ToolExecutionResult>>,
    started_at: Option<chrono::DateTime<chrono::Utc>>,
    finished_at: Option<chrono::DateTime<chrono::Utc>>,
    tool_id: Arc<ToolId>,
    tool_name: Arc<str>,
    lifecycle: BackgroundLifecycle,
    cancellation: CancellationSignal,
    /// The retained cancellation reason when cancellation intent committed
    /// (`Cancelling`): the registry keeps it so an executor-proven
    /// cancellation is canonicalized with the winning reason, and the stored
    /// result always agrees with the registry winner. It never manufactures
    /// a cancellation settlement on its own.
    cancel_reason: Option<CancellationReason>,
    progress: Option<ToolProgress>,
    result: Option<Arc<ToolExecutionResult>>,
    /// The retained terminal candidate while durable terminal publication is
    /// pending (`PublishingTerminal`). This is the settlement owner: after the
    /// executor returns, the registry retains the candidate until publication
    /// reaches a terminal outcome.
    pending_terminal: Option<TerminalCandidate>,
    /// Set when the runner spent its whole bounded terminal-publication
    /// budget without obtaining durable ownership (Issue #63). The runner
    /// has returned, so this record can no longer produce any external
    /// effect: it has reached its strongest available settlement while
    /// staying explicitly non-terminal, with the candidate retained. Runtime
    /// drain treats it as settled-with-failure evidence instead of waiting
    /// for a terminal state that can never arrive.
    publication_abandoned: bool,
    notification: NotificationState,
}

/// The registry-owned terminal settlement candidate of one execution.
///
/// Once the executor returns, this value is retained by the registry (in
/// [`BackgroundRecord::pending_terminal`]) so a durable publication failure
/// can never lose the executor result or leave a `Running` record with no
/// runner.
#[derive(Clone)]
struct TerminalCandidate {
    /// The terminal lifecycle the candidate settles to.
    settled: BackgroundLifecycle,
    /// The exact terminal result the candidate carries.
    result: Arc<ToolExecutionResult>,
}

/// One prepared (not yet committed) background dispatch.
struct PreparedRecord {
    prepared_at: tokio::time::Instant,
    record: BackgroundRecord,
    gate: Arc<Notify>,
    runner: tokio::task::JoinHandle<()>,
    bash_capture: Option<Arc<BashCaptureOwner>>,
    /// A foreground Bash stage. The process may run before ownership commit,
    /// but the record stays out of listing and publishes no terminal inbound
    /// until [`ConversationBackgroundRegistry::commit_dispatch_owned`].
    private_owner: Option<ExecutionCancellation>,
    settled: Arc<Notify>,
    private_result: Option<ToolExecutionResult>,
    progress_tx: Option<tokio::sync::mpsc::Sender<ToolProgress>>,
}

enum BackgroundExecutor {
    #[cfg(any(test, feature = "test-support"))]
    Tool(Arc<dyn ToolExecutor>),
    Bash(Arc<crate::tools::native::PreparedBash>),
}

impl BackgroundExecutor {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> crate::tools::executor::ToolExecutionHandle<'a> {
        match self {
            #[cfg(any(test, feature = "test-support"))]
            Self::Tool(executor) => {
                crate::tools::executor::start_tool_execution(&**executor, invocation, context)
            }
            Self::Bash(bash) => {
                drop(invocation);
                bash.start(context)
            }
        }
    }
}

/// The synchronized registry state.
struct BackgroundRegistryState {
    job_owner: Option<jobs::JobOwner>,
    supervisor: Option<ConversationInboundMailbox>,
    listing_key: std::collections::hash_map::RandomState,
    terminal_count: usize,
    activity_records: std::collections::HashSet<usize>,
    /// A scoped Goal admission excludes new preparations while its durable
    /// callback runs outside this mutex. Existing preparations preclude it.
    goal_idle_claimed: bool,
    prepared: HashMap<ToolExecutionId, PreparedRecord>,
    observation_generation: u64,
    records: Vec<BackgroundRecord>,
    index: HashMap<ToolExecutionId, usize>,
    jobs: HashMap<JobId, usize>,
    /// The read-only state observer, installed by the owning runtime client
    /// boundary (Issue #37). It fires while the registry lock is held.
    observer: Option<Arc<dyn BackgroundObserver>>,
    /// The narrow durability-failure seam of the owning conversation
    /// runtime (Issue #63), installed while the runtime is still inactive.
    /// It is invoked by the runner after the bounded terminal-publication
    /// budget is exhausted, never while the registry lock is held.
    failure_sink: Option<Arc<dyn BackgroundDurabilityFailureSink>>,
    /// The owning `ConversationRuntime`'s durability frontier (Issue #60):
    /// a new conversation-owned durable ownership commit must linearize
    /// against the runtime's `DurabilityFailed` commit on this shared gate.
    /// Installed by `ConversationRuntime::new` after the ownership
    /// transfer; a standalone registry has none and commits through the
    /// unbound-mailbox path.
    durability_gate: Option<Arc<DurabilityGate>>,
    /// Test-only synchronization hook at the dispatch ownership commit
    /// boundary; never present outside `#[cfg(test)]`.
    #[cfg(test)]
    commit_hook: Option<Arc<test_sync::CommitBoundaryHook>>,
    #[cfg(test)]
    publication_hook: Option<Arc<test_sync::CommitBoundaryHook>>,
    #[cfg(test)]
    ownership_wait: Option<Arc<Notify>>,
    /// Test-only asynchronous gate at the runner's first executor-poll
    /// authority arbitration; never present outside `#[cfg(test)]`.
    #[cfg(test)]
    first_poll_hook: Option<Arc<test_sync::FirstPollGate>>,
    #[cfg(test)]
    operation_poll_hook: Option<Arc<test_sync::FirstPollGate>>,
}

impl BackgroundRegistryState {
    fn record_terminal_order(&mut self, index: usize) {
        // Each append-only record commits at most once, so this is bounded by len().
        self.terminal_count += 1;
        self.records[index].terminal_order = Some(self.terminal_count);
    }
}

/// The conversation-owned authoritative background registry.
///
/// The registry is cheaply cloneable; all clones share one synchronized
/// state machine. Dispatch, settlement, cancellation, and queries all pass
/// through the same synchronization boundary, so no timing assumption is
/// ever made.
pub struct ConversationBackgroundRegistry {
    conversation_id: ConversationId,
    inner: Arc<Mutex<BackgroundRegistryState>>,
    child_jobs: Arc<std::sync::OnceLock<crate::runtime::subagent::ipc::jobs::Client>>,
    resources: BackgroundResources,
    state_version: tokio::sync::watch::Sender<u64>,
}

/// The synchronous Goal admission owns exactly one idle claim. Dropping it also
/// releases the frontier if the durable callback unwinds.
struct BackgroundGoalIdleClaim<'a>(&'a ConversationBackgroundRegistry);

impl Drop for BackgroundGoalIdleClaim<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        debug_assert!(state.goal_idle_claimed);
        state.goal_idle_claimed = false;
    }
}

impl Clone for ConversationBackgroundRegistry {
    fn clone(&self) -> Self {
        Self {
            conversation_id: self.conversation_id.clone(),
            inner: self.inner.clone(),
            child_jobs: self.child_jobs.clone(),
            resources: self.resources.clone(),
            state_version: self.state_version.clone(),
        }
    }
}

impl core::fmt::Debug for ConversationBackgroundRegistry {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ConversationBackgroundRegistry")
            .field("conversation_id", &self.conversation_id)
            .finish_non_exhaustive()
    }
}

impl ConversationBackgroundRegistry {
    /// Creates the background registry of one conversation.
    #[must_use]
    pub fn new(conversation_id: ConversationId, resources: BackgroundResources) -> Self {
        let (state_version, _) = tokio::sync::watch::channel(0);
        Self {
            conversation_id,
            child_jobs: Arc::default(),
            inner: Arc::new(Mutex::new(BackgroundRegistryState {
                job_owner: None,
                supervisor: None,
                listing_key: std::collections::hash_map::RandomState::new(),
                terminal_count: 0,
                activity_records: std::collections::HashSet::new(),
                goal_idle_claimed: false,
                prepared: HashMap::new(),
                observation_generation: 0,
                records: Vec::new(),
                index: HashMap::new(),
                jobs: HashMap::new(),
                observer: None,
                failure_sink: None,
                durability_gate: None,
                #[cfg(test)]
                commit_hook: None,
                #[cfg(test)]
                publication_hook: None,
                #[cfg(test)]
                ownership_wait: None,
                #[cfg(test)]
                first_poll_hook: None,
                #[cfg(test)]
                operation_poll_hook: None,
            })),
            resources,
            state_version,
        }
    }

    pub(crate) fn activity_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.state_version.subscribe()
    }

    fn notify_state_change(&self) {
        self.state_version.send_modify(|version| {
            *version = version.saturating_add(1);
        });
    }

    /// Installs the test-only synchronization hook at the dispatch
    /// ownership commit boundary. Only available under `#[cfg(test)]`;
    /// never used by production code.
    #[cfg(test)]
    pub(crate) fn install_commit_boundary_hook(&self, hook: Arc<test_sync::CommitBoundaryHook>) {
        let mut state = self.state();
        state.commit_hook = Some(hook);
    }

    #[cfg(test)]
    pub(crate) fn notify_on_ownership_wait(&self, notify: Arc<Notify>) {
        self.state().ownership_wait = Some(notify);
    }

    #[cfg(test)]
    pub(crate) fn install_publication_hook(&self, hook: Arc<test_sync::CommitBoundaryHook>) {
        self.state().publication_hook = Some(hook);
    }

    /// Installs the test-only asynchronous gate at the runner's first
    /// executor-poll authority arbitration. Only available under
    /// `#[cfg(test)]`; never used by production code.
    #[cfg(test)]
    pub(crate) fn install_first_poll_hook(&self, hook: Arc<test_sync::FirstPollGate>) {
        self.state().first_poll_hook = Some(hook);
    }

    /// Installs the durability-failure sink of the owning conversation
    /// runtime (Issue #63).
    ///
    /// `ConversationRuntime::new` installs it while the runtime is still
    /// inactive — and an inactive runtime refuses every background dispatch
    /// commit, so no execution record or runner exists yet and the
    /// installation can never race a settlement.
    pub(crate) fn install_failure_sink(&self, sink: Arc<dyn BackgroundDurabilityFailureSink>) {
        self.state().failure_sink = Some(sink);
    }

    /// Installs the owning runtime's durability frontier (Issue #60).
    ///
    /// A new conversation-owned background ownership commit must linearize
    /// against the runtime's `DurabilityFailed` commit on this shared gate.
    /// `ConversationRuntime::new` installs it after the ownership transfer;
    /// the runtime remains inactive until activation, so no dispatch commit
    /// can race the installation. A standalone registry never has one.
    pub(crate) fn install_durability_gate(&self, gate: Arc<DurabilityGate>) {
        self.state().durability_gate = Some(gate);
    }

    /// Installs the observer and captures every retained record snapshot
    /// as one atomic registry section.
    ///
    /// This is the background-registry half of the Issue #61 adapter
    /// bootstrap handshake: because installation and the record snapshot
    /// share the one registry synchronization boundary, a transition
    /// either linearizes before the section (its snapshot is in the
    /// returned seed and no observation was fired — the observer did not
    /// exist yet) or after it (the installed observer fires it into the
    /// bridge queue). No transition can be lost between the seed and the
    /// live observation stream and none can be applied twice.
    pub(crate) fn install_observer_and_snapshots(
        &self,
        observer: Arc<dyn BackgroundObserver>,
    ) -> (
        Vec<BackgroundExecutionSnapshot>,
        crate::runtime::identity::ObservationCollectionCut,
    ) {
        let mut state = self.state();
        state.observer = Some(observer);
        (
            state
                .records
                .iter()
                .rev()
                .take(32)
                .map(snapshot_of)
                .collect(),
            Self::observation_cut_locked(&state),
        )
    }

    /// The one `ConversationToolRuntime -> ConversationRuntime` ownership
    /// transfer, linearized against [`ConversationBackgroundRegistry::commit_dispatch_owned`].
    ///
    /// Under one registry critical section — the same synchronization
    /// boundary `commit_dispatch_owned` uses for its deciding mailbox-lifecycle
    /// observation — this method:
    ///
    /// ```text
    /// 1. requires a pristine background plane: no prepared dispatch and
    ///    no committed execution record;
    /// 2. claims the coordinator binding of the runtime identity;
    /// 3. binds the canonical mailbox runtime-owned with the fresh
    ///    `Inactive` shared lifecycle.
    /// ```
    ///
    /// The three steps share the registry lock with the dispatch ownership
    /// commit, so they serialize: either a standalone background commit
    /// linearizes first (its record is then visible here, and the claim is
    /// refused [`BackgroundOwnershipClaimError::NotQuiescent`]), or this
    /// transfer linearizes first (the mailbox becomes runtime-owned with
    /// the shared lifecycle `Inactive` before this section ends, and a
    /// later `commit_dispatch_owned` observes it and is refused with
    /// [`BackgroundDispatchError::ConversationInactive`]). A conversation
    /// runtime can therefore never be constructed over a tool runtime that
    /// already contains staged or committed background ownership state, and
    /// a standalone commit can never cross the transfer.
    ///
    /// The mailbox lifecycle bind nests the mailbox lock inside the held
    /// registry lock, the same order `commit_dispatch_owned` uses; no mailbox ->
    /// registry edge exists anywhere, so the lock graph stays acyclic.
    ///
    /// The `coordinator_claimed` atomic is the one-time binding of the
    /// tool-runtime identity ([`ConversationToolRuntime`](crate::tools::runtime::ConversationToolRuntime));
    /// the claim commits under this registry section, so a concurrent
    /// second transfer cannot interleave with the quiescence check. The
    /// `lifecycle` is the [`ConversationLifecycle`](crate::runtime::types::ConversationLifecycle)
    /// composed by the `ConversationRuntime` being constructed; activation
    /// (`Inactive -> Running`) is a later, distinct transition that every
    /// runtime-owned semantic boundary observes through this same handle.
    ///
    /// # Errors
    ///
    /// Returns [`BackgroundOwnershipClaimError::AlreadyClaimed`] when the
    /// identity is already bound to a conversation runtime and
    /// [`BackgroundOwnershipClaimError::NotQuiescent`] when the background
    /// plane is not pristine. On either failure nothing is consumed: no
    /// claim, no mailbox transition, no rollback residue.
    pub(crate) fn claim_conversation_runtime_inactive(
        &self,
        coordinator_claimed: &AtomicBool,
        lifecycle: &ConversationLifecycle,
    ) -> Result<(), BackgroundOwnershipClaimError> {
        let state = self.state();
        if state.goal_idle_claimed || !state.prepared.is_empty() || !state.records.is_empty() {
            return Err(BackgroundOwnershipClaimError::NotQuiescent);
        }
        if coordinator_claimed
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(BackgroundOwnershipClaimError::AlreadyClaimed);
        }
        self.resources.mailbox.bind_inactive(lifecycle);
        Ok(())
    }

    /// Reverts a claim taken by [`ConversationBackgroundRegistry::claim_conversation_runtime_inactive`]
    /// that a `ConversationRuntime` construction then failed after.
    ///
    /// Under the registry synchronization boundary the mailbox is restored
    /// to its exact previous standalone unbound state and the coordinator
    /// claim is cleared, so a rejected construction leaves no residue and a
    /// fresh claim of the same identity may be attempted again. This is
    /// never called on runtime drop: a successfully constructed
    /// `ConversationRuntime` owns its identity for its lifetime.
    pub(crate) fn release_conversation_runtime_claim(&self, coordinator_claimed: &AtomicBool) {
        let _state = self.state();
        self.resources.mailbox.unbind();
        coordinator_claimed.store(false, Ordering::Release);
    }

    /// Fires the installed observer for one record snapshot while the
    /// registry lock is held.
    fn observe_record(state: &mut BackgroundRegistryState, index: usize) {
        state.records[index].observation_layout = Arc::default();
        state.observation_generation = state.observation_generation.saturating_add(1);
        let cut = Self::observation_cut_locked(state);
        if let Some(observer) = &state.observer {
            observer.on_snapshot(
                &snapshot_of(&state.records[index]),
                cut,
                Some((state.records.len() - 1 - index) as u64),
            );
        }
    }

    /// The conversation this registry belongs to.
    #[must_use]
    pub fn conversation_id(&self) -> &ConversationId {
        &self.conversation_id
    }

    pub(crate) fn live_output_tail(&self, id: &ToolExecutionId) -> std::io::Result<(String, bool)> {
        let client_output = {
            let state = self.state();
            state
                .index
                .get(id)
                .and_then(|index| state.records.get(*index))
                .and_then(|record| {
                    record
                        .client_output
                        .clone()
                        .map(|path| (path, record.lifecycle.is_active()))
                })
        };
        if let Some((path, active)) = client_output {
            use rustx_execution_protocol::process::{ProcessReply, ProcessRequest};
            let Some((scope, operation)) = self
                .resources
                .workspace
                .execution_scope()
                .zip(crate::tools::native::bash_operation_at(&path))
                .filter(|_| active)
            else {
                return Err(std::io::Error::other("live output is no longer available"));
            };
            let endpoint = scope.endpoint()?;
            let key = operation.key_for(&endpoint)?;
            return match endpoint.process(&ProcessRequest::BashOutputTail {
                key,
                conversation: self.conversation_id.as_str().to_owned(),
            })? {
                ProcessReply::BashOutputTail {
                    text, truncated, ..
                } => Ok((text, truncated)),
                _ => Err(std::io::Error::other("live Bash output is unavailable")),
            };
        }
        #[cfg(any(test, feature = "test-support"))]
        return self.resources.tool_output.live_tail(id);
        #[cfg(not(any(test, feature = "test-support")))]
        Err(std::io::Error::other("live Bash output is unavailable"))
    }

    /// The conversation resources shared with detached runners.
    #[must_use]
    pub fn resources(&self) -> &BackgroundResources {
        &self.resources
    }

    /// Stage one: prepares a background dispatch.
    ///
    /// Validates that the invocation is a background invocation, allocates
    /// the next deterministic `exec_N` execution id under the registry
    /// synchronization boundary, creates the private prepared record with
    /// its own cancellation signal, and spawns the runner behind the
    /// start/commit gate. The runner cannot begin before the gate is
    /// released by [`ConversationBackgroundRegistry::commit_dispatch_owned`].
    ///
    /// # Errors
    ///
    /// Returns [`BackgroundDispatchError::NotBackgroundInvocation`] for a
    /// foreground invocation, or [`BackgroundDispatchError::GoalAdmissionInProgress`]
    /// when a Goal owns the idle frontier. Identity collisions and output
    /// allocation failures refuse preparation without overwriting a locator.
    #[cfg(any(test, feature = "test-support"))]
    pub fn prepare_dispatch(
        &self,
        invocation: &ToolInvocation,
        executor: &Arc<dyn ToolExecutor>,
        environment: ToolEnvironment,
    ) -> Result<PreparedBackgroundDispatch, BackgroundDispatchError> {
        self.prepare_dispatch_with_mcp_leases(
            invocation,
            executor,
            environment,
            McpRuntimeLeaseSet::default(),
        )
    }

    /// Stages a background dispatch while transferring explicit physical MCP
    /// generation leases from the originating attempt. The leases are owned
    /// by the detached runner after the dispatch commit and are released only
    /// when that runner settles or is rolled back.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn prepare_dispatch_with_mcp_leases(
        &self,
        invocation: &ToolInvocation,
        executor: &Arc<dyn ToolExecutor>,
        environment: ToolEnvironment,
        mcp_leases: McpRuntimeLeaseSet,
    ) -> Result<PreparedBackgroundDispatch, BackgroundDispatchError> {
        self.prepare_runner(
            invocation,
            BackgroundExecutor::Tool(executor.clone()),
            environment,
            mcp_leases,
            false,
        )
    }

    /// Prepares a native Bash job on the Session's bound Execution Client.
    ///
    /// # Errors
    ///
    /// Returns a typed refusal if the Client cannot register the operation and
    /// reserve its live output, or the Conversation cannot stage a runner.
    pub async fn prepare_native_bash(
        &self,
        invocation: &ToolInvocation,
        environment: ToolEnvironment,
        cancellation: &ExecutionCancellation,
    ) -> Result<PreparedBackgroundDispatch, BackgroundDispatchError> {
        self.prepare_native_bash_with_leases(
            invocation,
            environment,
            McpRuntimeLeaseSet::default(),
            cancellation,
        )
        .await
    }

    pub(crate) async fn prepare_native_bash_with_leases(
        &self,
        invocation: &ToolInvocation,
        environment: ToolEnvironment,
        leases: McpRuntimeLeaseSet,
        cancellation: &ExecutionCancellation,
    ) -> Result<PreparedBackgroundDispatch, BackgroundDispatchError> {
        if invocation.mode != ToolInvocationMode::Background {
            return Err(BackgroundDispatchError::NotBackgroundInvocation);
        }
        if invocation.tool_id.as_str() != "tool-bash" {
            return Err(BackgroundDispatchError::Output {
                detail: "native Bash is required".into(),
            });
        }
        self.ensure_job_admission()?;
        let prepared = crate::tools::native::PreparedBash::register(
            invocation,
            &self.resources.workspace,
            &self.conversation_id,
            &environment,
            cancellation,
        )
        .await
        .map_err(|error| BackgroundDispatchError::Output {
            detail: error.to_string(),
        })?;
        self.prepare_runner(
            invocation,
            BackgroundExecutor::Bash(Arc::new(prepared)),
            environment,
            leases,
            false,
        )
    }

    fn prepare_runner(
        &self,
        invocation: &ToolInvocation,
        executor: BackgroundExecutor,
        environment: ToolEnvironment,
        mcp_leases: McpRuntimeLeaseSet,
        private: bool,
    ) -> Result<PreparedBackgroundDispatch, BackgroundDispatchError> {
        if invocation.mode != ToolInvocationMode::Background {
            return Err(BackgroundDispatchError::NotBackgroundInvocation);
        }
        // Preparation is allowed during inactive composition, but a
        // draining/quiescent runtime cannot create another parked runner.
        // The counted guard remains held through insertion so drain can
        // either observe the prepared record or wait for this operation to
        // finish before aborting the private runner.
        let _admission = self
            .resources
            .mailbox
            .begin_preparation_admission()
            .map_err(|_| BackgroundDispatchError::ConversationInactive {
                conversation_id: self.conversation_id.clone(),
            })?;
        let mut state = self.state();
        // The private native stage must reserve its handoff before START.
        if state.goal_idle_claimed && (!private || matches!(&executor, BackgroundExecutor::Bash(_)))
        {
            return Err(BackgroundDispatchError::GoalAdmissionInProgress);
        }
        let execution_id = self
            .resources
            .tool_output
            .execution_identity()
            .map_err(|error| BackgroundDispatchError::Output {
                detail: error.to_string(),
            })?;
        if state.prepared.contains_key(&execution_id) || state.index.contains_key(&execution_id) {
            return Err(BackgroundDispatchError::Output {
                detail: "execution identity already reserved".into(),
            });
        }
        let (client_output, bash_capture) = match &executor {
            BackgroundExecutor::Bash(prepared) => (
                Some(prepared.output().to_path_buf()),
                Some(prepared.capture_owner().clone()),
            ),
            #[cfg(any(test, feature = "test-support"))]
            BackgroundExecutor::Tool(_) => {
                self.resources
                    .tool_output
                    .allocate_background_output(&execution_id)
                    .map_err(|error| BackgroundDispatchError::Output {
                        detail: error.to_string(),
                    })?;
                (None, None)
            }
        };
        let cancellation = CancellationSignal::new();
        let gate = Arc::new(Notify::new());
        // The effective attempt environment is captured here, at prepare
        // time — strictly before the background ownership commit — and the
        // detached runner retains exactly this immutable value for its whole
        // lifetime. It never queries the conversation's current capability
        // state later.
        let runner = self.spawn_runner(
            execution_id.clone(),
            invocation.clone(),
            executor,
            cancellation.clone(),
            gate.clone(),
            environment,
            mcp_leases,
        );
        let prepared = PreparedRecord {
            prepared_at: tokio::time::Instant::now(),
            record: BackgroundRecord {
                terminal_order: None,
                observation_layout: Arc::default(),
                bash: crate::tools::types::BashPresentation::from_arguments(
                    &invocation.tool_id,
                    &invocation.arguments,
                )
                .map(Arc::new),
                client_output,
                executor_started: false,
                execution_id: execution_id.clone(),
                job_id: None,
                invocation_id: invocation.id.clone(),
                unconfirmed: None,
                started_at: None,
                finished_at: None,
                tool_id: Arc::new(invocation.tool_id.clone()),
                tool_name: Arc::from(invocation.tool_name.as_str()),
                lifecycle: BackgroundLifecycle::Starting,
                cancellation,
                cancel_reason: None,
                publication_abandoned: false,
                progress: None,
                result: None,
                pending_terminal: None,
                notification: NotificationState::Pending,
            },
            gate,
            runner,
            bash_capture,
            private_owner: None,
            settled: Arc::new(Notify::new()),
            private_result: None,
            progress_tx: None,
        };
        state.prepared.insert(execution_id.clone(), prepared);
        drop(state);
        self.notify_state_change();
        Ok(PreparedBackgroundDispatch {
            registry: self.clone(),
            execution_id,
            committed: false,
        })
    }

    /// Aborts every prepared-but-uncommitted runner when conversation drain
    /// closes the ownership boundary. Prepared work has no durable ownership
    /// fact and its start gate has never been released, so aborting it cannot
    /// reclaim conversation-owned execution or discard a terminal fact.
    pub(crate) fn abort_prepared_for_drain(&self) {
        let mut state = self.state();
        state.prepared.retain(|execution_id, prepared| {
            #[cfg(not(any(test, feature = "test-support")))]
            let _ = execution_id;
            if let Some(owner) = &prepared.private_owner {
                prepared.record.cancel_reason.get_or_insert_with(|| {
                    if owner.is_cancelled() {
                        owner.reason()
                    } else {
                        CancellationReason::RuntimeShutdown
                    }
                });
                prepared.record.cancellation.cancel();
                return true;
            }
            prepared.runner.abort();
            #[cfg(any(test, feature = "test-support"))]
            self.resources
                .tool_output
                .discard_background_output(execution_id);
            false
        });
        drop(state);
        self.notify_state_change();
    }

    /// Waits for native ownership permission without holding registry state.
    /// Final lifecycle/cancellation validation and durable transfer are one
    /// synchronous commit section after the permission is obtained.
    ///
    /// # Errors
    /// Returns typed native admission, cancellation or durability refusal.
    pub async fn commit_dispatch_owned(
        &self,
        prepared: PreparedBackgroundDispatch,
        attempt_cancellation: &CancellationSignal,
    ) -> Result<BackgroundDispatchOutcome, BackgroundDispatchError> {
        self.commit_ownership(
            BackgroundOwnershipTransfer::Parked(Box::new(prepared)),
            attempt_cancellation,
        )
        .await
    }

    async fn commit_ownership(
        &self,
        mut transfer: BackgroundOwnershipTransfer,
        attempt_cancellation: &CancellationSignal,
    ) -> Result<BackgroundDispatchOutcome, BackgroundDispatchError> {
        let admission = self
            .resources
            .mailbox
            .begin_running_admission()
            .map_err(|_| BackgroundDispatchError::ConversationInactive {
                conversation_id: self.conversation_id.clone(),
            })?;
        let gate = self.state().durability_gate.clone();
        #[cfg(test)]
        if let Some(notify) = self.state().ownership_wait.take() {
            notify.notify_one();
        }
        let permission = match gate.as_ref() {
            Some(gate) => Some(tokio::select! {
                biased;
                () = attempt_cancellation.cancelled() => {
                    return Ok(BackgroundDispatchOutcome::RolledBack);
                }
                permission = gate.enter_ownership_commit_async() => permission,
            }),
            None => None,
        };
        let registry = self.clone();
        let cancellation = attempt_cancellation.clone();
        tokio::task::spawn_blocking(move || {
            let _admission = admission;
            let (execution_id, promotion) = match &transfer {
                BackgroundOwnershipTransfer::Parked(prepared) => (&prepared.execution_id, None),
                BackgroundOwnershipTransfer::Handoff(id, promotion) => (id, Some(promotion)),
            };
            let outcome = registry.commit_dispatch_with_permission(
                execution_id,
                &cancellation,
                permission.as_ref(),
                promotion,
            );
            if let BackgroundOwnershipTransfer::Parked(prepared) = &mut transfer {
                prepared.committed =
                    matches!(outcome, Ok(BackgroundDispatchOutcome::Accepted { .. }));
            }
            outcome
        })
        .await
        .map_err(|error| BackgroundDispatchError::Durable {
            detail: format!("background ownership worker failed: {error}"),
        })?
    }

    /// Synchronous unit fixtures exercise the final native commit section.
    /// Production uses the awaitable owner above, including on current-thread Tokio.
    ///
    /// # Errors
    /// Returns the same lifecycle, durability and dispatch errors as the native owner.
    #[cfg(test)]
    pub fn commit_dispatch(
        &self,
        mut prepared: PreparedBackgroundDispatch,
        attempt_cancellation: &CancellationSignal,
    ) -> Result<BackgroundDispatchOutcome, BackgroundDispatchError> {
        let gate = self.state().durability_gate.clone();
        let permission = gate.as_ref().map(DurabilityGate::enter_ownership_commit);
        let outcome = self.commit_dispatch_with_permission(
            &prepared.execution_id,
            attempt_cancellation,
            permission.as_ref(),
            None,
        );
        prepared.committed = matches!(outcome, Ok(BackgroundDispatchOutcome::Accepted { .. }));
        outcome
    }

    /// Stage two: commits the prepared dispatch (the linearization point).
    ///
    /// After awaitable permission acquisition, the registry boundary encloses
    /// the activation gate and final attempt-cancellation observation, so there is no unchecked
    /// window between the deciding observations and the prepared→owned
    /// transition.
    ///
    /// The activation gate is the owning conversation runtime's lifecycle:
    /// when this registry's mailbox is bound to an inactive
    /// `ConversationRuntime`, the commit is refused with
    /// [`BackgroundDispatchError::ConversationInactive`] and the prepared
    /// dispatch rolls back completely — no published record, no accepted
    /// result, and the runner is aborted and never begins (Issue #61:
    /// once a conversation tool runtime is claimed by a conversation
    /// runtime, new background ownership commits cannot begin before
    /// `ConversationRuntime::activate`). A standalone registry whose
    /// mailbox is unbound commits unconditionally.
    ///
    /// If the runtime is active and the attempt cancellation is observable
    /// at the boundary, the prepared dispatch rolls back completely under
    /// the boundary — no published record, no accepted result, and the
    /// runner is aborted and never begins. Otherwise conversation
    /// ownership commits exactly once: the record is published as
    /// `Starting` or as `Running` for private Bash promotion, the runner gate
    /// is released, and the accepted attempt-facing result is produced. No await or cancellation
    /// checkpoint can split the ownership commit from the accepted result.
    ///
    /// # Errors
    ///
    /// Returns [`BackgroundDispatchError::ConversationInactive`] when the
    /// owning conversation runtime has not been activated.
    #[allow(clippy::too_many_lines)] // Ownership COMMIT, rollback and native installation form one boundary.
    fn commit_dispatch_with_permission(
        &self,
        execution_id: &ToolExecutionId,
        attempt_cancellation: &CancellationSignal,
        ownership_permission: Option<&Result<DurabilityCommitGuard, OwnershipCommitRefused>>,
        promotion: Option<&BashPromotion>,
    ) -> Result<BackgroundDispatchOutcome, BackgroundDispatchError> {
        // Hold the shared lifecycle admission guard across the prepared
        // registry transfer. This keeps a parked ownership attempt inside
        // the runtime's settlement accounting; the narrower lifecycle
        // commit boundary below gives drain and the actual durable ownership
        // fact a deterministic total order.
        let _admission = self
            .resources
            .mailbox
            .begin_running_admission()
            .map_err(|_| BackgroundDispatchError::ConversationInactive {
                conversation_id: self.conversation_id.clone(),
            })?;
        let mut state = self.state();
        // Runtime durability frontier (Issue #60): a new conversation-owned
        // durable ownership commit must linearize against the owning
        // runtime's `DurabilityFailed` commit on one synchronization
        // boundary. The permission guard is held across the durable
        // ownership write and the record publication below, so a failure
        // that wins the gate first rejects this dispatch (the prepared
        // runner is aborted while still parked behind its gate), and an
        // ownership that wins first is already durably owned before the
        // failure can be published. A standalone registry has no runtime
        // gate and commits through the unbound-mailbox path. The gate
        // handle is copied out of the registry state first: the guard
        // borrows the gate, never the registry state, so the ownership
        // commit below may still mutate the state while the guard is held.
        if let Some(Err(refused)) = ownership_permission {
            // Reject: roll the prepared dispatch back completely — the
            // runner is aborted while still parked behind its start gate —
            // and report the runtime-owned health diagnostic.
            self.discard_parked_record(&mut state, execution_id);
            drop(state);
            self.notify_state_change();
            self.resources.mailbox.wake().notify_one();
            return Err(BackgroundDispatchError::DurabilityFailed {
                detail: refused.diagnostic.clone(),
            });
        }
        // The activation gate: observed under this registry critical
        // section, so the commit linearizes cleanly against
        // `ConversationRuntime::activate` — a commit that observes the
        // pre-activation state is refused, one that observes the
        // post-activation state is a real post-activation transition. On
        // refusal the prepared handle drops and rolls the dispatch back.
        if self.resources.mailbox.is_bound_inactive() {
            return Err(BackgroundDispatchError::ConversationInactive {
                conversation_id: self.conversation_id.clone(),
            });
        }
        // TEST-ONLY ownership-commit boundary: the registry lock is held and
        // the deciding cancellation observation is next. Tests park here to
        // make the linearization exact.
        #[cfg(test)]
        if let Some(hook) = &state.commit_hook {
            hook.enter();
        }
        // The hook above parks before the final ownership boundary. The
        // lifecycle commit boundary below serializes the decisive lifecycle
        // read, durable ownership fact, record publication, and runner-gate
        // release against `Running -> Draining`: drain wins first and this
        // closure is refused; the closure wins first and drain follows it.
        let commit_result = self.resources.mailbox.with_running_commit(|| {
            if self.resources.mailbox.is_bound_inactive() {
                self.discard_parked_record(&mut state, execution_id);
                return Err(BackgroundDispatchError::ConversationInactive {
                    conversation_id: self.conversation_id.clone(),
                });
            }
            if attempt_cancellation.is_cancelled() {
                // An unstarted dispatch rolls back at this cut. A private
                // foreground operation keeps its result and output here.
                self.discard_parked_record(&mut state, execution_id);
                return Ok(BackgroundDispatchOutcome::RolledBack);
            }
            if promotion.is_some() && state.goal_idle_claimed {
                return Err(BackgroundDispatchError::GoalAdmissionInProgress);
            }
            let Some(mut prepared_record) = state.prepared.remove(execution_id) else {
                return Ok(BackgroundDispatchOutcome::RolledBack);
            };
            if let Some(result) = prepared_record.private_result.take() {
                return Ok(BackgroundDispatchOutcome::ForegroundFinished(
                    self.finish_private_output(
                        execution_id,
                        result,
                        prepared_record.bash_capture.as_deref(),
                    ),
                ));
            }
            // Issue #12 (M9a): the durable ownership fact commits **before**
            // the runner's start gate is released, so a detached external
            // side effect can never begin without durable evidence of its
            // `ToolExecutionId`, its owning tool call, and the fact that
            // ownership committed. On a durable failure the dispatch rolls
            // back completely — the runner is aborted while still parked
            // behind its gate — so the crash-recovery fold never has to
            // reason about an execution the store never saw.
            let ownership = background_ownership_event(
                self.conversation_id.clone(),
                execution_id.clone(),
                &prepared_record.record,
                self.resources.clock.now(),
            );
            let committed = match self
                .resources
                .mailbox
                .commit_background_ownership(ownership)
            {
                Ok(committed) => committed,
                Err(error) => {
                    state.prepared.insert(execution_id.clone(), prepared_record);
                    self.discard_parked_record(&mut state, execution_id);
                    return Err(BackgroundDispatchError::Durable {
                        detail: error.to_string(),
                    });
                }
            };
            #[cfg(test)]
            if let Some(hook) = state.publication_hook.take() {
                hook.enter();
            }
            if let Some(capture) = prepared_record.bash_capture {
                capture.publish();
            }
            let output = prepared_record
                .record
                .client_output
                .clone()
                .unwrap_or_else(|| {
                    #[cfg(any(test, feature = "test-support"))]
                    return self
                        .resources
                        .tool_output
                        .background_output_path(execution_id);
                    #[cfg(not(any(test, feature = "test-support")))]
                    unreachable!("an accepted Bash job owns one Client capture");
                });
            let RuntimeEvent::BackgroundExecutionCommitted { job_id, .. } = committed.event else {
                unreachable!("the background capability commits only ownership facts");
            };
            let result = accepted_result(
                job_id,
                prepared_record.prepared_at.elapsed(),
                matches!(
                    &prepared_record.record.invocation_id,
                    ToolInvocationId::Programmatic { .. }
                ),
                prepared_record.record.lifecycle,
                &output,
                promotion,
            );
            let execution_id = execution_id.clone();
            let gate = prepared_record.gate.clone();
            let next_index = state.records.len();
            state.index.insert(execution_id.clone(), next_index);
            state.jobs.insert(job_id, next_index);
            prepared_record.record.job_id = Some(job_id);
            state.records.push(prepared_record.record);
            state.activity_records.insert(next_index);
            state.records[next_index].observation_layout = Arc::default();
            state.observation_generation = state.observation_generation.saturating_add(1);
            let cut = Self::observation_cut_locked(&state);
            if let Some(observer) = &state.observer {
                observer.on_committed(
                    &snapshot_of(&state.records[next_index]),
                    &committed,
                    cut,
                    Some(0),
                );
            }
            gate.notify_one();
            Ok(BackgroundDispatchOutcome::Accepted {
                execution_id,
                job_id,
                result,
            })
        });
        if commit_result.is_err() {
            // A drain that won before the final boundary leaves the prepared
            // record private. Roll it back before the counted admission is
            // released, so quiescence cannot become visible with a stale
            // prepared runner still owned by this dispatch.
            self.discard_parked_record(&mut state, execution_id);
        }
        // `ownership_permission` (the gate guard) drops with this scope,
        // after the record publication above: the DurabilityFailed commit
        // and this ownership commit have one total order on the gate.
        drop(state);
        self.notify_state_change();
        // A private preparation may have blocked the Goal idle cut. Refusals
        // and rollback have no terminal inbound of their own to wake admission.
        if !matches!(
            &commit_result,
            Ok(Ok(BackgroundDispatchOutcome::Accepted { .. }))
        ) {
            self.resources.mailbox.wake().notify_one();
        }
        match commit_result {
            Err(_) => Err(BackgroundDispatchError::ConversationInactive {
                conversation_id: self.conversation_id.clone(),
            }),
            Ok(result) => result,
        }
    }

    /// Absolute live-output path allocated for one background execution.
    /// Stages one Bash invocation privately and starts its single process.
    ///
    /// The record stays out of [`Self::listing`] and commits no ownership fact
    /// and no terminal inbound. [`PrivateBashStage::adopt`] is the only path
    /// that publishes the job, and only while the process is still running.
    #[cfg(test)]
    pub(crate) fn stage_private(
        &self,
        invocation: &ToolInvocation,
        executor: &Arc<dyn ToolExecutor>,
        environment: ToolEnvironment,
        mcp_leases: McpRuntimeLeaseSet,
        owner: ExecutionCancellation,
    ) -> Result<PrivateBashStage, BackgroundDispatchError> {
        self.stage_private_executor(
            invocation,
            BackgroundExecutor::Tool(executor.clone()),
            environment,
            mcp_leases,
            owner,
        )
    }

    pub(crate) fn stage_private_bash(
        &self,
        invocation: &ToolInvocation,
        bash: Arc<crate::tools::native::PreparedBash>,
        environment: ToolEnvironment,
        mcp_leases: McpRuntimeLeaseSet,
        owner: ExecutionCancellation,
    ) -> Result<PrivateBashStage, BackgroundDispatchError> {
        self.stage_private_executor(
            invocation,
            BackgroundExecutor::Bash(bash),
            environment,
            mcp_leases,
            owner,
        )
    }

    fn stage_private_executor(
        &self,
        invocation: &ToolInvocation,
        executor: BackgroundExecutor,
        environment: ToolEnvironment,
        mcp_leases: McpRuntimeLeaseSet,
        owner: ExecutionCancellation,
    ) -> Result<PrivateBashStage, BackgroundDispatchError> {
        let bash = match &executor {
            BackgroundExecutor::Bash(bash) => Some(bash.clone()),
            #[cfg(any(test, feature = "test-support"))]
            BackgroundExecutor::Tool(_) => None,
        };
        let bash_capture = bash.as_ref().map(|bash| bash.capture_owner().clone());
        if bash.is_some() {
            self.ensure_job_admission()?;
        }
        let dispatch = self.prepare_runner(invocation, executor, environment, mcp_leases, true)?;
        let (progress_tx, progress_rx) = tokio::sync::mpsc::channel(32);
        let settled = {
            let mut state = self.state();
            let prepared = state
                .prepared
                .get_mut(&dispatch.execution_id)
                .ok_or_else(|| BackgroundDispatchError::ConversationInactive {
                    conversation_id: self.conversation_id.clone(),
                })?;
            if let Some(bash) = bash {
                let registry = self.clone();
                let execution_id = dispatch.execution_id.clone();
                let owner = owner.clone();
                bash.set_start_gate(Arc::new(move || {
                    let state = registry.state();
                    state.index.contains_key(&execution_id) || owner.with_active(|| ()).is_some()
                }));
            }
            prepared.private_owner = Some(owner);
            prepared.progress_tx = Some(progress_tx);
            let settled = prepared.settled.clone();
            prepared.gate.notify_one();
            settled
        };
        Ok(PrivateBashStage {
            registry: self.clone(),
            execution_id: dispatch.execution_id.clone(),
            dispatch,
            progress_rx,
            settled,
            bash_capture,
        })
    }

    // The direct diagnostic fixtures use this same transition's owner.
    #[cfg_attr(not(any(test, feature = "test-support")), allow(clippy::unused_self))]
    fn finish_private_output(
        &self,
        id: &ToolExecutionId,
        result: ToolExecutionResult,
        bash_capture: Option<&BashCaptureOwner>,
    ) -> ToolExecutionResult {
        #[cfg(not(any(test, feature = "test-support")))]
        let _ = id;
        #[cfg(any(test, feature = "test-support"))]
        {
            let storage = &self.resources.tool_output;
            if result
                .truncation
                .as_ref()
                .is_some_and(|state| state.truncated)
                || matches!(
                    result.managed_output.as_deref(),
                    Some(
                        crate::tools::types::ManagedOutputContinuation::Partial { .. }
                            | crate::tools::types::ManagedOutputContinuation::Unavailable { .. }
                    )
                )
            {
                storage.settle_background_output(id);
            } else {
                storage.discard_background_output(id);
            }
        }
        Self::finish_unpromoted_bash(result, bash_capture)
    }

    fn finish_unpromoted_bash(
        mut result: ToolExecutionResult,
        bash_capture: Option<&BashCaptureOwner>,
    ) -> ToolExecutionResult {
        use crate::tools::types::ManagedOutputContinuation;

        let redundant_output = matches!(
            result.managed_output.as_deref(),
            Some(ManagedOutputContinuation::Complete { .. })
        ) && !result
            .truncation
            .as_ref()
            .is_some_and(|state| state.truncated);
        if let Some(capture) = bash_capture
            && (redundant_output
                || matches!(
                    result.managed_output.as_deref(),
                    Some(ManagedOutputContinuation::Unavailable { .. })
                ))
        {
            let _ = capture.discard();
        }
        if redundant_output {
            result.managed_output = None;
        }
        result
    }

    /// Requests cancellation of one execution and returns the canonical
    /// snapshot after processing the request.
    ///
    /// Cancellation is idempotent: for an already-cancelling or terminal
    /// execution the current snapshot is returned unchanged and the state is
    /// never destructively changed. An unknown execution id returns `None`.
    ///
    /// When cancellation intent commits, the cancellation reason is
    /// retained in the record; the registry is the settlement authority and
    /// uses it to canonicalize the final terminal result, so the registry
    /// winner and the stored result can never disagree.
    #[must_use]
    pub fn cancel(&self, execution_id: &ToolExecutionId) -> Option<BackgroundExecutionSnapshot> {
        self.cancel_with_reason(execution_id, BACKGROUND_CANCEL_REASON)
    }

    /// Requests cancellation with the cause owned by the caller. The first
    /// cancellation transition remains the absorbing registry winner; later
    /// requests are idempotent and cannot rewrite its cause.
    pub(crate) fn cancel_with_reason(
        &self,
        execution_id: &ToolExecutionId,
        reason: CancellationReason,
    ) -> Option<BackgroundExecutionSnapshot> {
        self.cancel_at_cut(execution_id, reason, None, snapshot_of)
            .unwrap_or_else(|_| self.snapshot(execution_id))
    }

    /// Commit cancellation intent at the native owner cut without awaiting physical settlement.
    pub(crate) fn cancel_intent(
        &self,
        execution_id: &ToolExecutionId,
        reason: CancellationReason,
    ) -> Result<Option<ToolExecutionId>, crate::runtime::inbound::MailboxError> {
        self.cancel_at_cut(execution_id, reason, None, |record| {
            record.execution_id.clone()
        })
    }

    fn cancel_at_cut<T>(
        &self,
        execution_id: &ToolExecutionId,
        reason: CancellationReason,
        stop_reason: Option<&str>,
        project: impl FnOnce(&BackgroundRecord) -> T,
    ) -> Result<Option<T>, crate::runtime::inbound::MailboxError> {
        // Cancellation of an already-owned execution is a settlement/control
        // mutation during drain, but a stale caller must not mutate the
        // registry or publish an observation after quiescence. Standalone
        // registries have no lifecycle and retain their existing behavior.
        let _settlement = self.resources.mailbox.begin_settlement_admission()?;
        let mut state = self.state();
        let Some(&index) = state.index.get(execution_id) else {
            return Ok(None);
        };
        {
            let record = &mut state.records[index];
            match record.lifecycle {
                BackgroundLifecycle::Starting | BackgroundLifecycle::Running => {
                    record.lifecycle = BackgroundLifecycle::Cancelling;
                    record.cancel_reason = Some(reason);
                    if let Some(stop_reason) = stop_reason {
                        tracing::info!(job_id = %execution_id, reason = ?stop_reason, "Job stop requested");
                    }
                    record.cancellation.cancel();
                }
                BackgroundLifecycle::Cancelling
                | BackgroundLifecycle::PublishingTerminal
                | BackgroundLifecycle::Succeeded
                | BackgroundLifecycle::Failed
                | BackgroundLifecycle::Denied
                | BackgroundLifecycle::Cancelled
                | BackgroundLifecycle::TimedOut
                | BackgroundLifecycle::OutcomeUnknown => {}
            }
        }
        Self::observe_record(&mut state, index);
        let receipt = project(&state.records[index]);
        drop(state);
        self.notify_state_change();
        Ok(Some(receipt))
    }

    fn observation_cut_locked(
        state: &BackgroundRegistryState,
    ) -> crate::runtime::identity::ObservationCollectionCut {
        crate::runtime::identity::ObservationCollectionCut {
            generation: state.observation_generation,
            total: state.records.len() as u64,
        }
    }
    #[cfg(test)]
    pub(crate) fn observation_cut(&self) -> crate::runtime::identity::ObservationCollectionCut {
        Self::observation_cut_locked(&self.state())
    }
    #[cfg(test)]
    pub(crate) fn observation_ordinal(
        &self,
        cut: crate::runtime::identity::ObservationCollectionCut,
        id: &ToolExecutionId,
    ) -> Result<u64, crate::runtime::identity::ObservationCollectionReadError> {
        let state = self.state();
        cut.validate_current(Self::observation_cut_locked(&state))?;
        let index = *state.index.get(id).ok_or(
            crate::runtime::identity::ObservationCollectionReadError::Unavailable(
                "native Job source unavailable",
            ),
        )?;
        Ok((state.records.len() - 1 - index) as u64)
    }
    pub(crate) fn contains_execution(&self, id: &ToolExecutionId) -> bool {
        self.state().index.contains_key(id)
    }

    pub(crate) fn with_observation_value_by_id<R>(
        &self,
        cut: crate::runtime::identity::ObservationCollectionCut,
        id: &ToolExecutionId,
        read: impl FnOnce(&BackgroundObservationValue<'_>) -> R,
    ) -> Result<R, crate::runtime::identity::ObservationCollectionReadError> {
        let source = {
            let state = self.state();
            cut.validate_current(Self::observation_cut_locked(&state))?;
            let index = *state.index.get(id).ok_or(
                crate::runtime::identity::ObservationCollectionReadError::Unavailable(
                    "native Job source unavailable",
                ),
            )?;
            observation_source_of(&state.records[index])
        };
        Ok(source.with_value(read))
    }
    #[cfg(test)]
    pub(crate) fn with_observation_value<R>(
        &self,
        cut: crate::runtime::identity::ObservationCollectionCut,
        ordinal: u64,
        read: impl FnOnce(&BackgroundObservationValue<'_>) -> R,
    ) -> Result<R, crate::runtime::identity::ObservationCollectionReadError> {
        let source = {
            let state = self.state();
            cut.validate_current(Self::observation_cut_locked(&state))?;
            let ordinal = usize::try_from(ordinal).map_err(|_| {
                crate::runtime::identity::ObservationCollectionReadError::InvalidRequest(
                    "invalid native collection ordinal",
                )
            })?;
            let index = state
                .records
                .len()
                .checked_sub(ordinal.saturating_add(1))
                .ok_or(
                    crate::runtime::identity::ObservationCollectionReadError::InvalidRequest(
                        "native collection ordinal exceeds frontier",
                    ),
                )?;
            observation_source_of(&state.records[index])
        };
        Ok(source.with_value(read))
    }
    pub(crate) fn with_observation_source_by_id<R>(
        &self,
        cut: crate::runtime::identity::ObservationCollectionCut,
        id: &ToolExecutionId,
        read: impl FnOnce(&BackgroundObservationSource) -> R,
    ) -> Result<R, crate::runtime::identity::ObservationCollectionReadError> {
        let source = {
            let state = self.state();
            cut.validate_current(Self::observation_cut_locked(&state))?;
            let index = *state.index.get(id).ok_or(
                crate::runtime::identity::ObservationCollectionReadError::Unavailable(
                    "native Job source unavailable",
                ),
            )?;
            observation_source_of(&state.records[index])
        };
        Ok(read(&source))
    }
    pub(crate) fn with_observation_source<R>(
        &self,
        cut: crate::runtime::identity::ObservationCollectionCut,
        ordinal: u64,
        read: impl FnOnce(&BackgroundObservationSource) -> R,
    ) -> Result<R, crate::runtime::identity::ObservationCollectionReadError> {
        let source = {
            let state = self.state();
            cut.validate_current(Self::observation_cut_locked(&state))?;
            let ordinal = usize::try_from(ordinal).map_err(|_| {
                crate::runtime::identity::ObservationCollectionReadError::InvalidRequest(
                    "invalid native collection ordinal",
                )
            })?;
            let index = state
                .records
                .len()
                .checked_sub(ordinal.saturating_add(1))
                .ok_or(
                    crate::runtime::identity::ObservationCollectionReadError::InvalidRequest(
                        "native collection ordinal exceeds frontier",
                    ),
                )?;
            observation_source_of(&state.records[index])
        };
        Ok(read(&source))
    }
    pub(crate) fn observation_sources_page(
        &self,
        cut: crate::runtime::identity::ObservationCollectionCut,
        offset: u64,
        limit: usize,
    ) -> Result<
        crate::runtime::identity::ObservationCollectionPage<BackgroundObservationSource>,
        crate::runtime::identity::ObservationCollectionReadError,
    > {
        if limit == 0 || limit > 32 {
            return Err(
                crate::runtime::identity::ObservationCollectionReadError::InvalidRequest(
                    "invalid native collection page bound",
                ),
            );
        }
        let state = self.state();
        cut.validate_current(Self::observation_cut_locked(&state))?;
        let start = usize::try_from(offset).map_err(|_| {
            crate::runtime::identity::ObservationCollectionReadError::InvalidRequest(
                "invalid native collection offset",
            )
        })?;
        if start > state.records.len() {
            return Err(
                crate::runtime::identity::ObservationCollectionReadError::InvalidRequest(
                    "native collection offset exceeds frontier",
                ),
            );
        }
        let end = start.saturating_add(limit).min(state.records.len());
        Ok(crate::runtime::identity::ObservationCollectionPage {
            cut,
            offset,
            items: (start..end)
                .map(|ordinal| {
                    observation_source_of(&state.records[state.records.len() - 1 - ordinal])
                })
                .collect(),
            next_offset: (end < state.records.len()).then_some(end as u64),
        })
    }
    /// The canonical snapshot of one execution, active or terminal.
    #[must_use]
    pub fn snapshot(&self, execution_id: &ToolExecutionId) -> Option<BackgroundExecutionSnapshot> {
        let state = self.state();
        let index = *state.index.get(execution_id)?;
        Some(snapshot_of(&state.records[index]))
    }

    /// Hold the existing owner without changing any activity fact.
    #[cfg(test)]
    pub(crate) fn with_activity_lock_for_test(&self, read: impl FnOnce()) {
        let state = self.state();
        read();
        drop(state);
    }
    pub(crate) fn wait_activity_ready(&self) {
        drop(self.state());
    }
    /// Includes private preparations as well as committed live records.
    pub(crate) fn with_activity<T>(&self, read: impl FnOnce(bool) -> T) -> Option<T> {
        let state = self.inner.try_lock().ok()?;
        let result = read(!state.prepared.is_empty() || !state.activity_records.is_empty());
        drop(state);
        Some(result)
    }

    pub(crate) fn owns_idle_work(&self) -> bool {
        let state = self.state();
        !state.prepared.is_empty()
            || state
                .records
                .iter()
                .any(|record| record.lifecycle.is_active())
    }

    #[cfg(test)]
    pub(crate) fn job_id_of(&self, execution_id: &ToolExecutionId) -> JobId {
        let state = self.state();
        state.records[state.index[execution_id]]
            .job_id
            .expect("a registered Job committed its handle")
    }

    /// Non-terminal snapshots in allocation order, excluding terminal records.
    #[must_use]
    pub fn active_snapshot(&self) -> Vec<BackgroundExecutionSnapshot> {
        let state = self.state();
        state
            .records
            .iter()
            .filter(|record| record.lifecycle.is_active())
            .map(snapshot_of)
            .collect()
    }

    /// All snapshots (active and terminal) in execution allocation order.
    ///
    /// Terminal records remain queryable for the conversation lifetime.
    #[must_use]
    pub fn all_snapshots(&self) -> Vec<BackgroundExecutionSnapshot> {
        let state = self.state();
        state.records.iter().map(snapshot_of).collect()
    }

    /// Start a newest-first enumeration at the current membership cut.
    #[must_use]
    pub fn listing(&self, active_only: bool, limit: usize) -> BackgroundExecutionListing {
        let state = self.state();
        let cut = JobListCut {
            before: state.records.len(),
            terminal_count: state.terminal_count,
            matched: state.records.len() - if active_only { state.terminal_count } else { 0 },
        };
        cut.page(&state, active_only, limit.min(MAX_JOB_LIST_LIMIT))
    }

    /// Read one page with current lifecycle values and membership fixed at page one.
    /// # Errors
    /// The cursor must belong to this conversation registry and activity filter.
    pub fn listing_page(
        &self,
        active_only: bool,
        cursor: Option<&str>,
    ) -> Result<BackgroundExecutionListing, &'static str> {
        let Some(cursor) = cursor else {
            return Ok(self.listing(active_only, MAX_JOB_LIST_LIMIT));
        };
        let state = self.state();
        let cut = JobListCut::decode(cursor, &state, active_only)
            .ok_or("Invalid Job list cursor for this conversation or active_only filter. Restart without cursor.")?;
        Ok(cut.page(&state, active_only, MAX_JOB_LIST_LIMIT))
    }

    /// The runner-owned settlement boundary of one execution.
    ///
    /// The first registry transition that commits either terminal completion
    /// or cancellation intent wins the race (see the module documentation).
    /// A terminal transition may claim at most one runtime inbound
    /// publication; duplicate settlement calls are idempotent no-ops.
    ///
    /// The durable terminal inbound commits **before** the terminal lifecycle
    /// (Issue #63, Finding 3): the terminal candidate is computed first, the
    /// notification is durably accepted, and only then is the record exposed
    /// as terminal. A durable acceptance failure leaves the record
    /// non-terminal and records the failure, so an observable terminal
    /// settlement always implies the terminal inbound already committed
    /// durably.
    ///
    /// When cancellation intent already committed (`Cancelling`), the
    /// executor still owns the physical terminal outcome. An executor-proven
    /// cancellation is canonicalized to `Cancelled` with the retained
    /// registry reason, preserving useful bounded result data and artifacts
    /// where present. Every other executor-proven settlement survives under
    /// its own truthful terminal state: a proven success settles as
    /// `Succeeded`, a known failure as `Failed`, a proven deadline
    /// settlement as `TimedOut`, and an unproven external outcome as
    /// `OutcomeUnknown` — a cancellation request is not a confirmed
    /// cancellation, so it never manufactures `Cancelled` over an
    /// executor-proven outcome and never collapses an unknown into
    /// `Failed`.
    ///
    /// This is durable publication attempt #1 of the production settlement
    /// continuation; [`ConversationBackgroundRegistry::settle_terminal`]
    /// drives the bounded retry and the explicit failure report.
    pub(crate) fn finish(&self, execution_id: &ToolExecutionId, result: &ToolExecutionResult) {
        // A committed runner may finish after the runtime has entered
        // `Draining`; this narrow guard keeps its durable terminal inbound,
        // observer callback, and terminal registry transition inside the
        // runtime's settlement boundary. A stale callback after quiescence is
        // refused before it can mutate anything.
        let Ok(_settlement) = self.resources.mailbox.begin_settlement_admission() else {
            return;
        };
        let mut state = self.state();
        let Some(index) = state.index.get(execution_id).copied() else {
            return;
        };
        // Issue #63 (Finding 3 + Blocker 2): compute the terminal candidate
        // **without** committing the lifecycle, durably accept the terminal
        // inbound notification, and only then commit the terminal lifecycle.
        // The observable terminal settlement therefore implies the terminal
        // inbound already obtained durable ownership. After the executor
        // returns, the candidate is retained by the registry until settlement
        // reaches a terminal outcome — it never disappears on a publication
        // failure.
        let candidate = {
            let record = &state.records[index];
            if record.lifecycle.is_terminal() {
                return;
            }
            let Some(candidate) = terminal_candidate(
                record.lifecycle,
                record.cancel_reason,
                record.executor_started,
                result,
            ) else {
                return;
            };
            candidate
        };
        let (settled, stored) = candidate;
        let stored = Arc::new(stored);
        // The registry retains the terminal candidate before publication, so
        // a durable acceptance failure cannot lose the executor result and
        // cannot leave a false `Running` state after the executor has
        // returned.
        state.records[index].pending_terminal = Some(TerminalCandidate {
            settled,
            result: stored.clone(),
        });
        let notification = terminal_inbound_message(
            execution_id,
            state.records[index]
                .job_id
                .expect("a settling Job committed its handle"),
            &state.records[index].tool_name,
            state.records[index].tool_id.as_str() == "tool-bash",
            settled,
            &stored,
            self.resources.clock.now(),
        );
        // The background terminal notification uses the same durable
        // acceptance owner as every other inbound producer (Issue #63), with
        // a deterministic producer correlation so a retry with the same
        // committed correlation can never publish a duplicate notification.
        // Durable acceptance commits **before** the terminal lifecycle.
        let correlation = format!("background-terminal:{}", execution_id.as_str());
        let event_id = EventId::new(format!("background-terminal-event:{execution_id}"));
        let event = crate::durable::background_facts::background_terminal_event(
            &self.conversation_id,
            &event_id,
            &notification,
            execution_id,
            settled,
        );
        let draft = crate::durable::background_facts::inbound_draft(notification, correlation);
        let mut committed_sequence = None;
        let finished_at = event.timestamp;
        let output = state.job_owner.as_ref().map(|owner| {
            jobs::published_output(&state.records[index], owner, settled, &stored, finished_at)
        });
        match self
            .resources
            .mailbox
            .accept_draft_with_event(draft, event, output)
        {
            Ok((_, committed)) => {
                #[cfg(test)]
                if let Some(hook) = state.publication_hook.take() {
                    hook.enter();
                }
                committed_sequence = Some(committed);
                state.record_terminal_order(index);
                let record = &mut state.records[index];
                record.lifecycle = settled;
                record.finished_at = Some(finished_at);
                record.result = Some(stored);
                record.notification = NotificationState::Published;
                record.pending_terminal = None;
            }
            Err(_error) => {
                // The terminal inbound did not obtain durable ownership, so
                // the record must NOT become terminal and must NOT stay
                // `Running` after the executor has returned; the runner now
                // continues only as the registry-owned settlement
                // continuation, which performs the bounded retry immediately
                // after this call returns.
                let record = &mut state.records[index];
                record.lifecycle = BackgroundLifecycle::PublishingTerminal;
                record.notification = NotificationState::Failed;
            }
        }
        if let Some(committed) = committed_sequence {
            state.activity_records.remove(&index);
            state.records[index].observation_layout = Arc::default();
            state.observation_generation = state.observation_generation.saturating_add(1);
            let cut = Self::observation_cut_locked(&state);
            if let Some(observer) = &state.observer {
                observer.on_committed(
                    &snapshot_of(&state.records[index]),
                    &committed,
                    cut,
                    Some((state.records.len() - 1 - index) as u64),
                );
            }
        } else {
            Self::observe_record(&mut state, index);
        }
        drop(state);
        self.notify_state_change();
    }

    /// The production settlement continuation of one returned executor
    /// (Issue #63): the runner drives the bounded terminal-publication
    /// budget itself, so no runtime-owned execution can leave its settlement
    /// path without terminal publication or an explicit degraded outcome.
    /// A standalone never-claimed registry may retain the candidate in
    /// `PublishingTerminal` after the bounded budget is exhausted because it
    /// has no owning `ConversationRuntime` to degrade.
    ///
    /// Attempt #1 runs inside [`ConversationBackgroundRegistry::finish`];
    /// exactly one registry-owned retry follows under the same
    /// deterministic correlation (`background-terminal:{execution_id}`),
    /// which resolves exactly-once even when attempt #1 committed durably
    /// but observed an error. When the bounded budget is exhausted, the
    /// terminal candidate remains retained in the explicit non-terminal
    /// `PublishingTerminal` state and the failure is reported to the
    /// owning conversation runtime through the installed
    /// [`BackgroundDurabilityFailureSink`]. There is no sleep, no hot loop,
    /// and no further attempt after the budget is spent.
    ///
    /// The failure report commits **before** the abandoned settlement fact
    /// (M9c): the sink callback is real semantic runtime work, so
    /// `publication_abandoned` — the fact runtime drain consumes as this
    /// owner's settlement — becomes observable only once that callback has
    /// returned and no conversation callback authority remains.
    fn settle_terminal(&self, execution_id: &ToolExecutionId, result: &ToolExecutionResult) {
        #[cfg(any(test, feature = "test-support"))]
        self.resources
            .tool_output
            .settle_background_output(execution_id);
        let supervisor = self.state().supervisor.clone();
        // Keep the root's settlement admission until its notification has finished.
        let _publication = supervisor
            .as_ref()
            .and_then(|mailbox| mailbox.begin_settlement_admission().ok());
        self.finish(execution_id, result);
        let Some(snapshot) = self.retry_terminal_publication(execution_id) else {
            return;
        };
        if snapshot.state != BackgroundLifecycle::PublishingTerminal {
            if let Some(mailbox) = &supervisor
                && snapshot.state.is_terminal()
            {
                self.notify_supervisor(mailbox, &snapshot);
            }
            return;
        }
        // The bounded publication budget is exhausted. This record has
        // reached its strongest available settlement: it will be able to act
        // no further, but it is explicitly not terminal.
        //
        // M9c settlement linearization. Reporting the failure is itself a
        // real conversation-facing callback of this runner: the sink upgrades
        // the owning `ConversationRuntime`, takes the coordinator lock,
        // mutates durability health and may publish a `DurabilityFailed`
        // observation. `publication_abandoned` is the settlement fact runtime
        // drain consumes (`unsettled_snapshot` / `wait_until_settled`), so it
        // must never become observable while that callback can still run —
        // otherwise drain could stop waiting on this owner, aggregate the
        // abandoned evidence and cache a failed shutdown *before* the runner
        // finished calling back into the conversation. The failure report
        // therefore commits before the abandoned fact:
        //
        //   publication retries exhausted
        //     -> failure sink callback begins
        //     -> failure sink callback completes
        //     -> publication_abandoned commit
        //     -> waiters notified
        //     -> zero remaining conversation callback authority
        //
        // The whole continuation runs under one settlement admission that is
        // released only after the abandoned fact is published, so neither
        // `mark_quiescent` (successful shutdown) nor `wait_for_no_admissions`
        // (failed shutdown, which leaves the lifecycle `Draining` and cannot
        // rely on admission refusal) can complete while the callback is live.
        let Ok(_settlement) = self.resources.mailbox.begin_settlement_admission() else {
            // Settlement is refused only after `Quiescent`, which drain
            // cannot publish while this record is still an unsettled
            // `PublishingTerminal` owner. Nothing may call back into the
            // conversation from here.
            return;
        };
        // The sink acquires the coordinator lock and the lock graph already
        // has a coordinator -> registry edge (the bootstrap handshake), so
        // the sink is invoked only after every registry lock acquisition
        // above has been released — never while the registry lock is held.
        let sink = self.state().failure_sink.clone();
        if let Some(sink) = sink {
            sink.terminal_publication_failed(
                execution_id,
                format!(
                    "the durable terminal publication of background execution {execution_id} failed persistently"
                ),
            );
        }
        // The last conversation-facing callback of this runner has returned.
        // Publishing the abandoned fact is what lets runtime drain stop
        // waiting on *this* record without abandoning any other owner; from
        // here the execution owns no remaining callback authority.
        self.mark_publication_abandoned(execution_id);
    }

    /// The bounded retry of the durable terminal publication of one
    /// execution that is in [`BackgroundLifecycle::PublishingTerminal`],
    /// using the retained terminal candidate and the stable correlation.
    ///
    /// This is attempt #2 of the runner-owned settlement continuation
    /// ([`ConversationBackgroundRegistry::settle_terminal`]), never an
    /// external polling API: a `PublishingTerminal` record always retains
    /// its candidate and reaches a terminal outcome through this seam
    /// without duplicating the terminal inbound (the correlation is
    /// exactly-once). For an already-terminal record it is an idempotent
    /// no-op returning the current snapshot.
    #[must_use]
    fn retry_terminal_publication(
        &self,
        execution_id: &ToolExecutionId,
    ) -> Option<BackgroundExecutionSnapshot> {
        let Ok(_settlement) = self.resources.mailbox.begin_settlement_admission() else {
            return self.snapshot(execution_id);
        };
        let mut state = self.state();
        let index = *state.index.get(execution_id)?;
        let Some(candidate) = state.records[index].pending_terminal.clone() else {
            let snapshot = snapshot_of(&state.records[index]);
            drop(state);
            return Some(snapshot);
        };
        if state.records[index].lifecycle != BackgroundLifecycle::PublishingTerminal {
            let snapshot = snapshot_of(&state.records[index]);
            drop(state);
            return Some(snapshot);
        }
        let notification = terminal_inbound_message(
            execution_id,
            state.records[index]
                .job_id
                .expect("a settling Job committed its handle"),
            &state.records[index].tool_name,
            state.records[index].tool_id.as_str() == "tool-bash",
            candidate.settled,
            &candidate.result,
            self.resources.clock.now(),
        );
        let correlation = format!("background-terminal:{}", execution_id.as_str());
        let event_id = EventId::new(format!("background-terminal-event:{execution_id}"));
        let event = crate::durable::background_facts::background_terminal_event(
            &self.conversation_id,
            &event_id,
            &notification,
            execution_id,
            candidate.settled,
        );
        let draft = crate::durable::background_facts::inbound_draft(notification, correlation);
        let mut committed_sequence = None;
        let finished_at = event.timestamp;
        let output = state.job_owner.as_ref().map(|owner| {
            jobs::published_output(
                &state.records[index],
                owner,
                candidate.settled,
                &candidate.result,
                finished_at,
            )
        });
        match self
            .resources
            .mailbox
            .accept_draft_with_event(draft, event, output)
        {
            Ok((_, committed)) => {
                #[cfg(test)]
                if let Some(hook) = state.publication_hook.take() {
                    hook.enter();
                }
                committed_sequence = Some(committed);
                state.record_terminal_order(index);
                let record = &mut state.records[index];
                record.lifecycle = candidate.settled;
                record.finished_at = Some(finished_at);
                record.result = Some(candidate.result);
                record.notification = NotificationState::Published;
                record.pending_terminal = None;
            }
            Err(_error) => {
                state.records[index].notification = NotificationState::Failed;
            }
        }
        if let Some(committed) = committed_sequence {
            state.activity_records.remove(&index);
            state.records[index].observation_layout = Arc::default();
            state.observation_generation = state.observation_generation.saturating_add(1);
            let cut = Self::observation_cut_locked(&state);
            if let Some(observer) = &state.observer {
                observer.on_committed(
                    &snapshot_of(&state.records[index]),
                    &committed,
                    cut,
                    Some((state.records.len() - 1 - index) as u64),
                );
            }
        } else {
            Self::observe_record(&mut state, index);
        }
        let snapshot = snapshot_of(&state.records[index]);
        drop(state);
        self.notify_state_change();
        Some(snapshot)
    }

    /// Records that one execution spent its whole bounded terminal-publication
    /// budget and completed its last conversation-facing failure callback;
    /// only the durable terminal fact is missing.
    ///
    /// This is the settlement commit of the runner's continuation: it is
    /// invoked only after [`BackgroundDurabilityFailureSink::terminal_publication_failed`]
    /// has returned, so once `publication_abandoned` is observable the
    /// execution owns no remaining conversation callback authority — no
    /// failure-sink callback, no observer callback, no Pending Inbound
    /// attempt, no durability-health mutation, no terminal retry and no
    /// semantic registry mutation can follow it.
    fn mark_publication_abandoned(&self, execution_id: &ToolExecutionId) {
        {
            let mut state = self.state();
            let Some(index) = state.index.get(execution_id).copied() else {
                return;
            };
            if state.records[index].lifecycle != BackgroundLifecycle::PublishingTerminal {
                return;
            }
            state.records[index].publication_abandoned = true;
            state.activity_records.remove(&index);
        }
        self.notify_state_change();
    }

    /// The active executions that runtime drain must still supervise.
    ///
    /// Exclude exhausted native control failures as well as abandoned
    /// publications. Both retain unresolved ownership evidence for drain.
    /// A record whose durable terminal publication was abandoned is excluded:
    /// the abandoned fact is published only after the runner exhausted
    /// durable terminal publication *and* completed every remaining
    /// conversation-facing failure callback, so it owns no callback authority
    /// and can produce no further external effect — re-cancelling and
    /// re-awaiting it would spin forever. It remains explicit non-terminal
    /// evidence through
    /// [`ConversationBackgroundRegistry::abandoned_publications`].
    #[must_use]
    pub(crate) fn unsettled_snapshot(&self) -> Vec<BackgroundExecutionSnapshot> {
        let state = self.state();
        state
            .records
            .iter()
            .filter(|record| {
                record.lifecycle.is_active()
                    && !record.publication_abandoned
                    && record.unconfirmed.is_none()
            })
            .map(snapshot_of)
            .collect()
    }

    pub(crate) fn configuration_busy(&self) -> bool {
        let state = self.state();
        state.goal_idle_claimed
            || !state.prepared.is_empty()
            || state
                .records
                .iter()
                .any(|record| record.lifecycle.is_active())
    }

    /// Claims the Goal's idle frontier without holding this mutex across the
    /// callback's child recovery probes or durable Goal-round admission.
    ///
    /// Existing preparations prevent the claim. A claim prevents new Job
    /// preparation and private Bash promotion. No ownership commit can cross
    /// the callback's idle decision. Reads, cancellation and drain stay available.
    pub(crate) fn with_goal_idle<T>(&self, operation: impl FnOnce() -> T) -> Option<T> {
        {
            let mut state = self.state();
            if state.goal_idle_claimed
                || !state.prepared.is_empty()
                || state
                    .records
                    .iter()
                    .any(|record| record.lifecycle.is_active())
            {
                return None;
            }
            state.goal_idle_claimed = true;
        }
        let _claim = BackgroundGoalIdleClaim(self);
        Some(operation())
    }

    /// Executions without a durable terminal publication after the runner
    /// returned. This includes native custody failures that prevented any
    /// publication attempt. Drain must not claim successful quiescence.
    #[must_use]
    pub(crate) fn abandoned_publications(&self) -> Vec<ToolExecutionId> {
        let state = self.state();
        state
            .records
            .iter()
            .filter(|record| record.publication_abandoned || record.unconfirmed.is_some())
            .map(|record| record.execution_id.clone())
            .collect()
    }

    /// Waits until one execution reaches its strongest available settlement:
    /// a terminal lifecycle, an exhausted native control failure, or an
    /// abandoned durable terminal publication. The runner has no remaining
    /// conversation callback authority — the abandoned fact is committed only
    /// after the runner's last conversation-facing failure callback returned.
    ///
    /// Unlike a terminal-only wait this can never strand runtime drain, and
    /// unlike a global durability-health check it never reports one record's
    /// failure as another record's settlement.
    pub(crate) async fn wait_until_settled(&self, execution_id: &ToolExecutionId) {
        // Runtime drain checks abandoned_publications separately to report its
        // aggregate failure. Both observers use the exact same owner frontier.
        let _ = self.wait_job(execution_id).await;
    }

    /// Updates the latest bounded progress snapshot of one execution and
    /// emits the corresponding canonical execution fact through the narrow
    /// event seam, when one is attached.
    ///
    /// Every progress notification is normalized through the one shared
    /// UTF-8-safe bound (`bound_tool_progress`), the same normalization the
    /// foreground path uses. Only the current/latest bounded progress
    /// snapshot is retained; no unbounded progress history exists in the
    /// registry. Progress of a terminal execution is ignored.
    fn forward_private_progress(&self, execution_id: &ToolExecutionId, progress: &ToolProgress) {
        let state = self.state();
        let Some(prepared) = state.prepared.get(execution_id) else {
            return;
        };
        if let Some(sender) = &prepared.progress_tx {
            let _ = sender.try_send(bound_tool_progress(progress.clone()));
        }
    }

    pub fn report_progress(&self, execution_id: &ToolExecutionId, progress: ToolProgress) {
        self.forward_private_progress(execution_id, &progress);
        let Ok(_settlement) = self.resources.mailbox.begin_settlement_admission() else {
            return;
        };
        let bounded = bound_tool_progress(progress);
        let mut state = self.state();
        let Some(index) = state.index.get(execution_id).copied() else {
            return;
        };
        {
            let record = &mut state.records[index];
            if !record.lifecycle.is_active() {
                return;
            }
            record.progress = Some(bounded.clone());
        }
        Self::observe_record(&mut state, index);
        let record = &state.records[index];
        // This event describes a canonical Assistant call. Other callers own
        // their exact progress in the Job record without inventing an alias.
        let event = record.invocation_id.canonical_call_id().map(|call_id| {
            RuntimeEvent::ToolExecutionProgress {
                tool_call_id: call_id.clone(),
                tool_id: record.tool_id.as_ref().clone(),
                execution_id: Some(execution_id.clone()),
                progress: bounded,
            }
        });
        drop(state);
        if let (Some(sink), Some(event)) = (&self.resources.event_sink, event) {
            sink.emit(event);
        }
        self.notify_state_change();
    }

    /// The synchronized registry state.
    ///
    /// # Panics
    ///
    /// Panics only if the registry lock is poisoned, which would mean a
    /// previous operation panicked while holding the lock.
    fn state(&self) -> std::sync::MutexGuard<'_, BackgroundRegistryState> {
        self.inner
            .lock()
            .expect("background registry lock poisoned")
    }

    /// The runner-owned start boundary: the published `Starting` record
    /// transitions to `Running` immediately before the executor begins.
    /// A record already claimed by cancellation intent stays `Cancelling`.
    fn mark_running(&self, execution_id: &ToolExecutionId) {
        let mut state = self.state();
        if let Some(prepared) = state.prepared.get_mut(execution_id) {
            prepared.record.executor_started = true;
            prepared.record.started_at = Some(self.resources.clock.now());
            if prepared.record.lifecycle == BackgroundLifecycle::Starting {
                prepared.record.lifecycle = BackgroundLifecycle::Running;
            }
            return;
        }
        let Some(index) = state.index.get(execution_id).copied() else {
            return;
        };
        {
            let record = &mut state.records[index];
            if record.lifecycle == BackgroundLifecycle::Starting {
                record.executor_started = true;
                record.started_at = Some(self.resources.clock.now());
                record.lifecycle = BackgroundLifecycle::Running;
            } else {
                return;
            }
        }
        Self::observe_record(&mut state, index);
        drop(state);
        self.notify_state_change();
    }

    /// Waits for the captured immutable Job until its owner can make no further
    /// lifecycle progress: a durable terminal result, or typed publication
    /// failure. Subscribe before inspecting both facts in one registry cut so
    /// neither terminal publication nor abandonment can lose its wakeup.
    ///
    /// # Errors
    /// Returns [`BackgroundWaitError::UnknownJob`] for an unowned identity, or
    /// [`BackgroundWaitError::PublicationAbandoned`] once publication is
    /// permanently abandoned by this exact Job's owner.
    ///
    /// # Panics
    /// Panics only if the registry state lock is poisoned. The state-change
    /// channel cannot close while this registry owns its sender. The returned
    /// waiter retains only read state and its exact identity, not executor
    /// resources or the durable mailbox; sender loss reports abandoned publication.
    pub fn wait_until_terminal(
        &self,
        execution_id: &ToolExecutionId,
    ) -> futures_util::future::BoxFuture<
        'static,
        Result<BackgroundExecutionSnapshot, BackgroundWaitError>,
    > {
        let inner = self.inner.clone();
        let mut version = self.state_version.subscribe();
        let execution_id = execution_id.clone();
        Box::pin(async move {
            let mut closed = false;
            loop {
                {
                    let state = inner.lock().expect("background registry lock poisoned");
                    let index = state
                        .index
                        .get(&execution_id)
                        .copied()
                        .ok_or(BackgroundWaitError::UnknownJob)?;
                    let record = &state.records[index];
                    if record.lifecycle.is_terminal() {
                        return Ok(snapshot_of(record));
                    }
                    if record.publication_abandoned {
                        return Err(BackgroundWaitError::PublicationAbandoned);
                    }
                }
                if closed {
                    return Err(BackgroundWaitError::PublicationAbandoned);
                }
                closed = version.changed().await.is_err();
            }
        })
    }

    /// Waits for one execution to enter cancellation settlement using the
    /// registry's state-change notification. This narrow seam is used by
    /// runtime supervision tests to distinguish cancellation intent from the
    /// later terminal transition without polling.
    #[cfg(test)]
    pub(crate) async fn wait_until_cancelling(
        &self,
        execution_id: &ToolExecutionId,
    ) -> Option<BackgroundExecutionSnapshot> {
        let mut version = self.state_version.subscribe();
        loop {
            if let Some(snapshot) = self.snapshot(execution_id)
                && snapshot.state == BackgroundLifecycle::Cancelling
            {
                return Some(snapshot);
            }
            version.changed().await.ok()?;
        }
    }

    /// Rolls a prepared dispatch back: the runner is aborted, the private
    /// record is dropped, and the live-output file allocated at prepare
    /// time is discarded best-effort, so a failed pre-commit dispatch
    /// leaves no orphan file behind. No detached execution exists
    /// afterwards.
    fn rollback_prepared(&self, execution_id: &ToolExecutionId) {
        let discarded = {
            let mut state = self.state();
            self.discard_prepared_record(&mut state, execution_id)
        };
        if discarded {
            self.notify_state_change();
            // No canonical terminal notification exists for a private owner.
            // Revisit a Goal idle decision that this preparation blocked.
            self.resources.mailbox.wake().notify_one();
        }
    }

    /// A handoff refusal leaves the running operation and its output with
    /// the foreground caller. Only an unstarted detached dispatch rolls back.
    fn discard_parked_record(
        &self,
        state: &mut BackgroundRegistryState,
        execution_id: &ToolExecutionId,
    ) {
        if state
            .prepared
            .get(execution_id)
            .is_some_and(|p| p.private_owner.is_none())
        {
            self.discard_prepared_record(state, execution_id);
        }
    }

    /// The shared prepared-dispatch rollback under the held registry lock:
    /// aborts the parked runner and discards its allocated live-output
    /// file.
    // The direct diagnostic fixtures use this same transition's owner.
    #[cfg_attr(not(any(test, feature = "test-support")), allow(clippy::unused_self))]
    fn discard_prepared_record(
        &self,
        state: &mut BackgroundRegistryState,
        execution_id: &ToolExecutionId,
    ) -> bool {
        if let Some(prepared) = state.prepared.get_mut(execution_id)
            && prepared.private_owner.is_some()
            && prepared.private_result.is_none()
        {
            // Detach the caller's progress receiver and let the running shell
            // complete its normal TERM/KILL/reap settlement.
            prepared.progress_tx.take();
            prepared.record.cancellation.cancel();
            return true;
        }
        if let Some(prepared) = state.prepared.remove(execution_id) {
            prepared.runner.abort();
            #[cfg(any(test, feature = "test-support"))]
            self.resources
                .tool_output
                .discard_background_output(execution_id);
            true
        } else {
            false
        }
    }

    /// Spawns the gated runner of one background execution.
    #[allow(clippy::too_many_arguments)]
    fn spawn_runner(
        &self,
        execution_id: ToolExecutionId,
        invocation: ToolInvocation,
        executor: BackgroundExecutor,
        cancellation: CancellationSignal,
        gate: Arc<Notify>,
        environment: ToolEnvironment,
        mcp_leases: McpRuntimeLeaseSet,
    ) -> tokio::task::JoinHandle<()> {
        let registry = self.clone();
        tokio::spawn(async move {
            gate.notified().await;
            // Keep the explicit physical generation owners alive from
            // dispatch publication until the detached execution settles.
            let _mcp_leases = mcp_leases;
            let mut private_owner = registry
                .state()
                .prepared
                .get(&execution_id)
                .and_then(|prepared| prepared.private_owner.clone());
            #[cfg(test)]
            let first_poll_hook = registry.state().first_poll_hook.clone();
            // TEST-ONLY first-poll boundary: the cached owner is already
            // acquired and the first executor poll is the next executor
            // contact — exactly where a stale authority used to retire an
            // already-adopted operation. The gate is awaited, so no OS
            // worker ever parks here.
            #[cfg(test)]
            if let Some(gate) = &first_poll_hook {
                gate.enter().await;
            }
            registry.mark_running(&execution_id);
            let reporter = BackgroundProgressReporter {
                registry: registry.clone(),
                execution_id: execution_id.clone(),
            };
            let resources = &registry.resources;
            // The record — not a start-time copy — is the absorbing cause
            // authority of this execution. The runner starts before any
            // cancellation exists, so the executor must read the winner
            // when it observes cancellation.
            let cause = Arc::new(BackgroundCancellationCause {
                registry: registry.clone(),
                execution_id: execution_id.clone(),
            });
            // Detached work has no attempt or ToolResult-batch authority.
            let context = ToolExecutionContext::new(
                &registry.conversation_id,
                Some(&execution_id),
                ExecutionCancellation::new(cancellation.clone(), cause),
                &resources.workspace,
                &reporter,
                &resources.artifacts,
                &resources.tool_output,
                &environment,
            );
            // The registry remains the detached lifecycle owner. Cancellation
            // transfers physical ownership to the same settlement plane used
            // by foreground execution; foreground deadline policy is absent.
            let result = {
                let crate::tools::executor::ToolExecutionHandle {
                    completion,
                    settlement,
                } = executor.start(invocation, context);
                #[cfg(test)]
                {
                    let operation_poll_hook = registry.state().operation_poll_hook.clone();
                    if let Some(gate) = operation_poll_hook {
                        gate.enter().await;
                    }
                }
                tokio::pin!(completion);
                tokio::pin!(settlement);
                let drive_completion = std::future::poll_fn(|cx| {
                    if let Some(owner) = private_owner.take() {
                        // The first physical poll can spawn Bash. Serialize it
                        // with the live foreground cancellation grant.
                        owner
                            .with_active(|| completion.as_mut().poll(cx))
                            .unwrap_or_else(|| {
                                // A refused grant is absorbing — the attempt
                                // stays cancelled — so the second cut reads
                                // the durable-ownership authority under the
                                // same registry mutex the ownership commit
                                // holds across its own deciding
                                // attempt-cancellation check and the
                                // prepared -> owned transfer:
                                // - A commit that observes the
                                //   already-cancelled attempt rolls back and
                                //   never inserts `index`; the refused grant
                                //   proves cancellation is already
                                //   observable, so no commit that decides
                                //   after this read can transfer either.
                                // - A commit that passed that check before
                                //   the cancellation keeps the registry lock
                                //   through `index` insertion and finishes
                                //   deciding before this read can start.
                                // `index` membership is therefore the exact
                                // transfer evidence: present means the
                                // conversation-owned Job's own cancellation
                                // authority governs this as-yet-unstarted
                                // operation — the retired attempt's
                                // cancellation is the expected
                                // post-promotion teardown, not Job evidence —
                                // while absent means the stage is still
                                // private or already rolled back and the
                                // refused attempt grant retires it. The
                                // executor poll itself runs after the guard
                                // drops, outside the registry mutex.
                                let committed = registry.state().index.contains_key(&execution_id);
                                if committed {
                                    completion.as_mut().poll(cx)
                                } else {
                                    std::task::Poll::Ready(
                                        crate::tools::native::support::cancelled_result(
                                            owner.reason(),
                                        ),
                                    )
                                }
                            })
                    } else {
                        completion.as_mut().poll(cx)
                    }
                });
                tokio::select! {
                biased;
                () = cancellation.cancelled() => {
                    match settlement.as_mut().await {
                        crate::tools::executor::ToolSettlement::Confirmed(result) => result,
                        crate::tools::executor::ToolSettlement::Unconfirmed { detail } => {
                            ToolExecutionResult {
                                todo_effects: Vec::new(),
                                deliveries: Vec::new(),
                                status: ToolExecutionStatus::OutcomeUnknown { detail },
                                content: Vec::new(),
                                duration_ms: 0,
                                exit_code: None,
                                artifacts: Vec::new(),
                                truncation: None,
                                workflow: None,
                                managed_output: None,
                            }
                        }
                    }
                },
                result = drive_completion => result,
                }
            };
            registry.deliver_runner_result(&execution_id, result).await;
        })
    }

    /// Stores a private-stage result without a terminal inbound, or publishes
    /// the normal terminal once the record has been adopted into the listing.
    async fn deliver_runner_result(
        &self,
        execution_id: &ToolExecutionId,
        result: ToolExecutionResult,
    ) {
        let path = {
            let mut state = self.state();
            if let Some(prepared) = state.prepared.get_mut(execution_id)
                && prepared.private_owner.is_some()
            {
                let settled = prepared.settled.clone();
                if prepared.progress_tx.is_some() {
                    prepared.private_result = Some(result);
                } else {
                    state.prepared.remove(execution_id);
                    #[cfg(any(test, feature = "test-support"))]
                    self.resources
                        .tool_output
                        .discard_background_output(execution_id);
                }
                drop(state);
                settled.notify_one();
                self.notify_state_change();
                self.resources.mailbox.wake().notify_one();
                return;
            }
            state
                .index
                .get(execution_id)
                .and_then(|index| state.records[*index].client_output.clone())
        };
        if matches!(result.status, ToolExecutionStatus::OutcomeUnknown { .. })
            && let Some(path) = path
        {
            self.confirm_bash_settlement(execution_id, path, Arc::new(result))
                .await;
            return;
        }
        self.settle_terminal(execution_id, &result);
    }
}

/// The conversation background registry record is the absorbing
/// cancellation-cause authority of one detached execution.
///
/// The registry commits the cause at the one `Starting|Running -> Cancelling`
/// transition and never rewrites it, so this view is a live read of that one
/// store. It is deliberately not a second cause store: an execution that has
/// not been cancelled reports the conversation-owned default.
struct BackgroundCancellationCause {
    registry: ConversationBackgroundRegistry,
    execution_id: ToolExecutionId,
}

impl crate::runtime::cancellation::CancellationCause for BackgroundCancellationCause {
    fn cause(&self) -> CancellationReason {
        let state = self.registry.state();
        state
            .index
            .get(&self.execution_id)
            .and_then(|index| state.records[*index].cancel_reason)
            .or_else(|| {
                state
                    .prepared
                    .get(&self.execution_id)
                    .and_then(|p| p.record.cancel_reason)
            })
            .unwrap_or(BACKGROUND_CANCEL_REASON)
    }
}

fn snapshot_of(record: &BackgroundRecord) -> BackgroundExecutionSnapshot {
    BackgroundExecutionSnapshot {
        job_id: record.job_id.expect("published Job has a handle"),
        bash: record.bash.clone(),
        execution_id: record.execution_id.clone(),
        tool_id: record.tool_id.clone(),
        tool_name: record.tool_name.clone(),
        state: record.lifecycle,
        progress: record.progress.clone(),
        result: record.result.clone(),
    }
}

/// The deterministic accepted result of a successful background dispatch.
///
/// Renders the Job ID and stable Client output path for either launch.
/// The executor appends decoded text to the file from the first byte. The
/// receipt exposes its locator as ordinary textual metadata.
fn accepted_result(
    job_id: JobId,
    elapsed: std::time::Duration,
    programmatic: bool,
    state: BackgroundLifecycle,
    output_path: &std::path::Path,
    promotion: Option<&BashPromotion>,
) -> ToolExecutionResult {
    let route = if programmatic { "await tools." } else { "" };
    let (reason, launch) = if let Some(promotion) = promotion {
        (
            "foreground_timeout",
            format!(
                "Command moved to background. Foreground waiting ended after {} seconds. The process continues.",
                promotion.budget.as_secs_f64()
            ),
        )
    } else {
        (
            "requested",
            "Command started directly in background.".into(),
        )
    };
    let id = job_id.to_string();
    let guidance = format!(
        "{launch} Inspect with {route}job_output({{job_id:{id:?}}}), \
         wait with {route}job_output({{job_id:{id:?},wait:true}}), \
         or stop with {route}job_kill({{job_id:{id:?}}}). \
         Completion is delivered to the conversation automatically. Do not restart the command or poll rapidly."
    );
    let (output, truncated) = promotion
        .and_then(|promotion| promotion.output.as_ref())
        .map_or(("", promotion.is_some()), |(text, truncated)| {
            (text.as_str(), *truncated)
        });
    let mut value = serde_json::json!({
        "job_id": job_id,
        "status": JobStatus::from(state),
        "background_reason": reason,
        "output": output,
        "truncated": truncated,
        "full_output_path": output_path.to_string_lossy(),
        "wall_time_seconds": elapsed.as_secs_f64(),
        "note": guidance,
    });
    // Escaping control characters can expand the tail by up to six times.
    if value.to_string().len() > crate::tools::limits::MAX_MODEL_TOOL_RESULT_BYTES {
        let start = output.ceil_char_boundary(output.len().saturating_sub(8 * 1024));
        value["output"] = serde_json::json!(&output[start..]);
        value["truncated"] = serde_json::json!(true);
    }
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: ToolExecutionStatus::Success,
        content: vec![ToolResultContent::Json { value }],
        duration_ms: 0,
        exit_code: None,
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

/// Reuse the owner inbox for one completion. Native Bash keeps the log in
/// the Job. Publish only the status and typed output continuation so a wait
/// and its notification never inject the same log into model input twice.
fn terminal_inbound_message(
    execution_id: &ToolExecutionId,
    job_id: JobId,
    tool_name: &str,
    native_bash: bool,
    state: BackgroundLifecycle,
    result: &ToolExecutionResult,
    timestamp: chrono::DateTime<chrono::Utc>,
) -> UserMessageBlock {
    let mut text = format!("Job {job_id} ({tool_name}) settled: {}", state.name());
    let projection = if native_bash {
        result.project_with_content(&[])
    } else {
        result.model_facing_projection()
    };
    if !projection.is_empty() {
        text.push_str("\n\nResult:\n");
        text.push_str(&projection.as_text());
    }
    let mut content = vec![UserContentBlock::Text(TextBlock { text })];
    for artifact in &result.artifacts {
        content.push(UserContentBlock::File(artifact.clone()));
    }
    UserMessageBlock {
        id: MessageId::new(format!("background-{}-terminal", execution_id.as_str())),
        content,
        source: UserSource::Runtime,
        kind: InboundKind::Message,
        timestamp: Some(timestamp),
    }
}

/// Computes the terminal settlement candidate of one returned executor.
///
/// The lifecycle never claims a stronger external outcome than the canonical
/// [`ToolExecutionStatus`] proves: a proven success settles as `Succeeded`,
/// a known failure as `Failed`, policy/approval refusal as `Denied`,
/// a proven deadline settlement as `TimedOut`,
/// and an unproven external outcome as `OutcomeUnknown`. `Cancelling` is
/// non-terminal: cancellation intent committed there, but the executor owns
/// the physical terminal outcome. Only an executor-proven `Cancelled` is
/// canonicalized to `Cancelled` with the retained registry reason and the
/// phase derived from the registry's logical start frontier (`BeforeStart`
/// or `DuringExecution`); a cancellation request alone can never
/// manufacture a cancellation settlement over an executor-proven success,
/// failure, timeout, or honest unknown — a cancellation request is not a
/// confirmed cancellation.
///
/// Returns `None` when the record cannot transition (already terminal or
/// `PublishingTerminal`).
fn terminal_candidate(
    lifecycle: BackgroundLifecycle,
    cancel_reason: Option<CancellationReason>,
    executor_started: bool,
    result: &ToolExecutionResult,
) -> Option<(BackgroundLifecycle, ToolExecutionResult)> {
    let phase = if executor_started {
        ToolCancellationPhase::DuringExecution
    } else {
        ToolCancellationPhase::BeforeStart
    };
    Some(match lifecycle {
        BackgroundLifecycle::Starting | BackgroundLifecycle::Running => match result.status {
            ToolExecutionStatus::Success => (BackgroundLifecycle::Succeeded, result.clone()),
            ToolExecutionStatus::Cancelled { reason, .. } => {
                // `executor_started` records whether `mark_running` crossed
                // the detached runner's logical start frontier. Do not trust a
                // provisional executor-provided phase; the registry owns
                // the canonical phase.
                let mut canonical = result.clone();
                canonical.status = ToolExecutionStatus::Cancelled { reason, phase };
                (BackgroundLifecycle::Cancelled, canonical)
            }
            ToolExecutionStatus::Denied { .. } => (BackgroundLifecycle::Denied, result.clone()),
            ToolExecutionStatus::Failed { .. } => (BackgroundLifecycle::Failed, result.clone()),
            ToolExecutionStatus::TimedOut => (BackgroundLifecycle::TimedOut, result.clone()),
            ToolExecutionStatus::OutcomeUnknown { .. } => {
                (BackgroundLifecycle::OutcomeUnknown, result.clone())
            }
        },
        BackgroundLifecycle::Cancelling => match result.status {
            ToolExecutionStatus::Success => {
                // The executor raced past the cancellation request and
                // proved physical success. Cancellation intent owns the
                // request fact and its reason, but it cannot overwrite a
                // terminal outcome the executor already proved.
                (BackgroundLifecycle::Succeeded, result.clone())
            }
            ToolExecutionStatus::Denied { .. } => (BackgroundLifecycle::Denied, result.clone()),
            ToolExecutionStatus::Failed { .. } => (BackgroundLifecycle::Failed, result.clone()),
            ToolExecutionStatus::TimedOut => {
                // The executor proved the deadline settlement; the
                // cancellation request did not manufacture it.
                (BackgroundLifecycle::TimedOut, result.clone())
            }
            ToolExecutionStatus::OutcomeUnknown { .. } => {
                // The executor could not prove the external outcome after
                // the cancellation request (for example an unconfirmed
                // remote termination). A cancellation request is not a
                // confirmed cancellation result, so the honest unknown
                // survives the cancellation winner.
                (BackgroundLifecycle::OutcomeUnknown, result.clone())
            }
            ToolExecutionStatus::Cancelled { .. } => {
                // The executor proved physical cancellation settlement;
                // the registry owns the canonical reason and phase. The
                // `Starting|Running -> Cancelling` transition always commits
                // the reason, so a missing reason here is a broken internal
                // invariant, never a recoverable condition.
                let reason = cancel_reason
                    .expect("Cancelling background execution must retain its cancellation reason");
                let mut canonical = result.clone();
                canonical.status = ToolExecutionStatus::Cancelled { reason, phase };
                (BackgroundLifecycle::Cancelled, canonical)
            }
        },
        BackgroundLifecycle::PublishingTerminal
        | BackgroundLifecycle::Succeeded
        | BackgroundLifecycle::Failed
        | BackgroundLifecycle::Denied
        | BackgroundLifecycle::Cancelled
        | BackgroundLifecycle::TimedOut
        | BackgroundLifecycle::OutcomeUnknown => return None,
    })
}

/// The durable ownership fact of one detached execution (Issue #12, M9a).
///
/// The fact carries exactly the identity a restart needs to answer "which
/// `ToolExecutionId` existed, for which `ToolCall`/tool, and was ownership
/// committed?" — never the invocation arguments, the environment, or any
/// executor state, all of which are process-local runtime state.
///
/// The envelope carries no attempt identity: a committed background execution
/// deliberately outlives the attempt that dispatched it, so binding the fact
/// to that attempt's durable lifecycle would make the attempt's own terminal
/// contradict a still-open background execution.
fn background_ownership_event(
    conversation_id: ConversationId,
    execution_id: ToolExecutionId,
    record: &BackgroundRecord,
    timestamp: chrono::DateTime<chrono::Utc>,
) -> rustx_durable::store::journal::BackgroundOwnership {
    let invocation_id = record.invocation_id.clone();
    let tool_id = record.tool_id.as_ref().clone();
    let tool_name = record.tool_name.to_string();
    Box::new(move |job_id| RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(format!("background-committed-event:{execution_id}")),
        sequence: 0,
        conversation_id,
        attempt_id: None,
        turn_id: None,
        timestamp,
        event: RuntimeEvent::BackgroundExecutionCommitted {
            execution_id,
            job_id,
            invocation_id,
            tool_id,
            tool_name,
        },
    })
}

/// The recovery-generated terminal publication of one detached execution that
/// was durably owned but never settled before the process restarted (Issue
/// #12, M9a).
///
/// The identity contract is deliberately **identical** to the live settlement
/// path — the same `MessageId` and the same producer correlation — so a live
/// publication and a recovery publication are mutually exclusive by
/// construction: whichever commits first owns the one notification, and the
/// other is either refused by the durable `background:{execution_id}`
/// lifecycle terminal or resolved as an idempotent correlation retry.
///
/// The published state is [`BackgroundTerminalState::OutcomeUnknown`], never
/// `Failed`: the old task/process did not survive the restart and its actual
/// external outcome is unknown. Nothing is relaunched.
/// The background progress reporter handed to detached executors: it
/// updates the registry's latest progress snapshot and emits the
/// corresponding canonical execution fact.
struct BackgroundProgressReporter {
    registry: ConversationBackgroundRegistry,
    execution_id: ToolExecutionId,
}

impl ProgressReporter for BackgroundProgressReporter {
    fn report(&self, progress: ToolProgress) {
        self.registry.report_progress(&self.execution_id, progress);
    }
}

/// Test-only synchronization for the dispatch ownership commit boundary.
///
/// [`CommitBoundaryHook::enter`] is called by `commit_dispatch_owned` while the
/// registry synchronization lock is held, immediately before the deciding
/// attempt-cancellation observation. It signals `entered` and parks the
/// calling thread until the test calls `proceed`, so a test can prove the
/// exact linearization: cancellation made observable after `entered` but
/// before `proceed` is necessarily observed at the protected boundary and
/// rolls the prepared dispatch back; a commit released without
/// interruption is never reclaimable by a later attempt cancellation.
///
/// All synchronization is `std` (mutex + condvar) because the commit
/// boundary is a `std` mutex critical section; the parking blocks the OS
/// thread, so the race tests run on a multi-threaded runtime. The runner's
/// first-poll boundary is the exception: it lives inside an async task,
/// so [`FirstPollGate`] parks purely through `await` and never blocks an
/// OS worker — a failed assertion cannot hang the test runtime. This
/// module exists only under `#[cfg(test)]`.
#[cfg(test)]
pub(crate) mod test_sync {
    use std::sync::{Condvar, Mutex};

    use tokio::sync::watch;

    /// The two-phase gate of the commit boundary.
    #[derive(Debug, Default)]
    pub(crate) struct CommitBoundaryHook {
        state: Mutex<HookState>,
        condvar: Condvar,
    }

    #[derive(Debug, Default)]
    struct HookState {
        entered: bool,
        proceed: bool,
    }

    impl CommitBoundaryHook {
        /// Signals that the commit boundary was entered (the registry lock
        /// is held and the deciding cancellation observation is next), then
        /// blocks until [`CommitBoundaryHook::proceed`].
        pub(crate) fn enter(&self) {
            let mut state = self.state.lock().expect("commit hook lock poisoned");
            state.entered = true;
            self.condvar.notify_all();
            while !state.proceed {
                state = self.condvar.wait(state).expect("commit hook wait poisoned");
            }
        }

        /// Blocks until the commit boundary was entered.
        pub(crate) fn wait_entered(&self) {
            let mut state = self.state.lock().expect("commit hook lock poisoned");
            while !state.entered {
                state = self.condvar.wait(state).expect("commit hook wait poisoned");
            }
        }

        /// Releases a parked commit boundary.
        pub(crate) fn proceed(&self) {
            let mut state = self.state.lock().expect("commit hook lock poisoned");
            state.proceed = true;
            self.condvar.notify_all();
        }
    }

    /// A one-use async (entered, resume) gate of the runner's first-poll
    /// boundary.
    ///
    /// [`FirstPollGate::enter`] is called by the spawned runner after it
    /// acquired the cached foreground owner and before its first executor
    /// poll; it publishes `entered` and then asynchronously parks until the
    /// test calls [`FirstPollGate::resume`]. Both directions are awaited, so
    /// no synchronous `Condvar` and no `spawn_blocking` waiter ever holds an
    /// OS thread: a regression or a failed assertion unwinds instead of
    /// hanging the test runtime.
    #[derive(Debug)]
    pub(crate) struct FirstPollGate {
        entered: watch::Sender<bool>,
        resume: watch::Sender<bool>,
    }

    impl Default for FirstPollGate {
        fn default() -> Self {
            Self {
                entered: watch::channel(false).0,
                resume: watch::channel(false).0,
            }
        }
    }

    impl FirstPollGate {
        /// Publishes `entered`, then asynchronously parks until
        /// [`FirstPollGate::resume`].
        pub(crate) async fn enter(&self) {
            self.entered.send_replace(true);
            self.resume
                .subscribe()
                .wait_for(|resume| *resume)
                .await
                .expect("the first-poll gate outlives its parked runner");
        }

        /// Asynchronously waits until the runner reached the boundary.
        pub(crate) async fn wait_entered(&self) {
            self.entered
                .subscribe()
                .wait_for(|entered| *entered)
                .await
                .expect("the first-poll gate outlives its parked runner");
        }

        /// Releases the parked runner.
        pub(crate) fn resume(&self) {
            self.resume.send_replace(true);
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    mod contract;

    use crate::durable::{CanonicalStore, InboxStore, JournalStore};
    use std::sync::Arc;

    use tokio::sync::{Notify, watch};

    use super::test_sync::{CommitBoundaryHook, FirstPollGate};
    use super::{
        BACKGROUND_CANCEL_REASON, BackgroundDispatchOutcome, BackgroundExecutionListing,
        BackgroundExecutor, BackgroundLifecycle, BackgroundRecord, BackgroundResources,
        ConversationBackgroundRegistry, NotificationState,
    };
    use crate::events::{RecordingEventSink, RuntimeEvent};
    use crate::runtime::identity::{ConversationId, JobId, ToolCallId, ToolExecutionId, ToolId};
    use crate::runtime::inbound::ConversationInboundMailbox;
    use crate::runtime::types::CancellationReason;
    use crate::tools::artifacts::ArtifactStore;
    use crate::tools::deadline::ToolProgressCapability;
    use crate::tools::environment::ToolEnvironment;
    use crate::tools::executor::{ToolExecutionContext, ToolExecutor};
    use crate::tools::invocation::ForegroundHandoff;
    use crate::tools::types::{
        ToolExecutionResult, ToolExecutionStatus, ToolInvocation, ToolInvocationMode, ToolProgress,
        ToolResultContent,
    };
    use crate::tools::workspace::Workspace;

    fn success() -> ToolExecutionResult {
        ToolExecutionResult {
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            status: ToolExecutionStatus::Success,
            content: Vec::new(),
            duration_ms: 0,
            exit_code: None,
            artifacts: Vec::new(),
            truncation: None,
            workflow: None,
            managed_output: None,
        }
    }

    #[test]
    fn background_launch_receipts_share_one_json_shape() {
        let path = std::path::Path::new("/output");
        let receipt = |state, promotion: Option<super::BashPromotion>| {
            let result = super::accepted_result(
                JobId::FIRST,
                std::time::Duration::from_millis(250),
                false,
                state,
                path,
                promotion.as_ref(),
            );
            let [ToolResultContent::Json { value }] = result.content.as_slice() else {
                panic!("expected one JSON receipt");
            };
            assert_eq!(result.status, ToolExecutionStatus::Success);
            assert_eq!(result.exit_code, None);
            let projected = result.model_facing_projection().as_text();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&projected).unwrap(),
                *value
            );
            value.clone()
        };
        let explicit = receipt(BackgroundLifecycle::Starting, None);
        assert_eq!(explicit["job_id"], "1000");
        assert_eq!(explicit["status"], "starting");
        assert_eq!(explicit["background_reason"], "requested");
        assert_eq!(explicit["full_output_path"], "/output");
        assert_eq!(explicit["wall_time_seconds"], 0.25);
        assert_eq!(explicit["output"], "");
        assert_eq!(explicit["truncated"], false);
        assert!(explicit.get("exit_code").is_none());
        let note = explicit["note"].as_str().unwrap();
        assert!(note.contains("Command started directly in background"));
        assert!(note.contains("job_output("));
        assert!(!note.contains("tools."));
        let promoted = |output| {
            receipt(
                BackgroundLifecycle::Running,
                Some(super::BashPromotion {
                    budget: std::time::Duration::from_millis(250),
                    output,
                }),
            )
        };
        let value = promoted(Some(("first line\nsecond line\n".into(), false)));
        assert_eq!(value["background_reason"], "foreground_timeout");
        assert_eq!(value["status"], "running");
        assert_eq!(value["output"], "first line\nsecond line\n");
        assert_eq!(value["truncated"], false);
        assert!(
            value["note"]
                .as_str()
                .unwrap()
                .contains("Foreground waiting ended")
        );
        assert_eq!(promoted(None)["truncated"], true);
        let bounded = promoted(Some(("\u{0001}".repeat(16 * 1024), false)));
        assert_eq!(bounded["output"], "\u{0001}".repeat(8 * 1024));
        assert_eq!(bounded["truncated"], true);
    }

    #[test]
    fn native_bash_terminal_notice_does_not_repeat_the_job_log() {
        let result = ToolExecutionResult {
            content: vec![ToolResultContent::Json {
                value: serde_json::json!({ "combined": "first\nsecond", "stderr": "second" }),
            }],
            exit_code: Some(12),
            ..success()
        };
        let message = super::terminal_inbound_message(
            &ToolExecutionId::new("exec_01900000-0000-7000-8000-000000000009"),
            JobId::FIRST,
            "bash",
            true,
            BackgroundLifecycle::Failed,
            &result,
            chrono::Utc::now(),
        );
        let [crate::message::types::UserContentBlock::Text(block)] = &message.content[..] else {
            panic!("expected the bash terminal notification to contain one text block");
        };
        assert!(block.text.contains("settled: failed"));
        assert!(!block.text.contains("first"));
        assert!(!block.text.contains("second"));
    }

    struct RecordingProgress;

    impl crate::tools::executor::ProgressReporter for RecordingProgress {
        fn report(&self, _progress: ToolProgress) {}
    }

    fn stage_bash(
        fixture: &TestRegistry,
        executor: &Arc<dyn ToolExecutor>,
        cancellation: &crate::agent::cancellation::AgentCancellation,
    ) -> crate::tools::background::PrivateBashStage {
        fixture
            .registry
            .stage_private(
                &background_invocation("bash"),
                executor,
                ToolEnvironment::new(),
                crate::tools::mcp::McpRuntimeLeaseSet::default(),
                cancellation.execution_cancellation(),
            )
            .expect("private stage")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn foreground_budget_hides_a_short_command_from_the_registry() {
        let fixture = registry("conv_5229248d-eb62-70e9-8cd9-7c339ef1e611");
        let (executor, mut started, release) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let cancellation =
            crate::agent::cancellation::AgentCancellation::new(CancellationReason::UserRequested);
        let stage = stage_bash(&fixture, &executor, &cancellation);
        started.wait_for(|started| *started).await.unwrap();
        assert_eq!(
            fixture.registry.listing(false, 16).matched,
            0,
            "a private stage must not list a job before the deadline"
        );
        release.send_replace(true);
        let result = crate::tools::native::drive_private_bash(
            stage,
            &ForegroundHandoff::new(std::time::Duration::from_secs(5)),
            &cancellation.execution_cancellation(),
            &RecordingProgress,
        )
        .await;
        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(fixture.registry.listing(false, 16).matched, 0);
        assert!(
            fixture.mailbox.select_pending_batch().unwrap().is_none(),
            "a short foreground command publishes no terminal inbound"
        );
    }

    struct CollectProgress(std::sync::Mutex<Vec<String>>);

    impl crate::tools::executor::ProgressReporter for CollectProgress {
        fn report(&self, progress: ToolProgress) {
            if let Some(message) = progress.message {
                self.0.lock().expect("progress").push(message);
            }
        }
    }

    struct PrintingExecutor {
        started: watch::Sender<bool>,
    }

    impl ToolExecutor for PrintingExecutor {
        fn start<'a>(
            &'a self,
            _invocation: ToolInvocation,
            context: ToolExecutionContext<'a>,
        ) -> crate::tools::executor::ToolExecutionHandle<'a> {
            let cancellation = context.cancellation.clone();
            let started = self.started.clone();
            crate::tools::executor::ToolExecutionHandle::settled_by_operation(
                Box::pin(async move {
                    context.progress.report(ToolProgress {
                        message: Some("printing".to_owned()),
                        completed: None,
                        total: None,
                    });
                    started.send_replace(true);
                    context.cancellation.cancelled().await;
                    ToolExecutionResult {
                        todo_effects: Vec::new(),
                        deliveries: Vec::new(),
                        status: ToolExecutionStatus::Cancelled {
                            reason: context.cancellation.reason(),
                            phase: crate::tools::types::ToolCancellationPhase::DuringExecution,
                        },
                        content: Vec::new(),
                        duration_ms: 0,
                        exit_code: None,
                        artifacts: Vec::new(),
                        truncation: None,
                        workflow: None,
                        managed_output: None,
                    }
                }),
                cancellation,
            )
        }

        fn progress_capability(&self) -> ToolProgressCapability {
            ToolProgressCapability::None
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn foreground_budget_prints_progress_and_cancels_without_listing_a_job() {
        let fixture = registry("conv_5229248d-eb62-70e9-8cd9-7c339ef1e613");
        let (started_tx, mut started) = watch::channel(false);
        let executor: Arc<dyn ToolExecutor> = Arc::new(PrintingExecutor {
            started: started_tx,
        });
        let cancellation =
            crate::agent::cancellation::AgentCancellation::new(CancellationReason::UserRequested);
        let stage = stage_bash(&fixture, &executor, &cancellation);
        started.wait_for(|started| *started).await.unwrap();
        assert_eq!(fixture.registry.listing(false, 16).matched, 0);
        let progress = CollectProgress(std::sync::Mutex::new(Vec::new()));
        let execution = cancellation.execution_cancellation();
        let handoff = ForegroundHandoff::new(std::time::Duration::from_secs(30));
        assert!(cancellation.request_cancel(CancellationReason::RuntimeShutdown));
        stage.cancel(cancellation.reason());
        // Both progress and settlement are ready before the foreground owner
        // is polled. It must deliver the progress before returning the result.
        tokio::time::timeout(std::time::Duration::from_secs(5), stage.settled.notified())
            .await
            .expect("the process has settled");
        let result =
            crate::tools::native::drive_private_bash(stage, &handoff, &execution, &progress).await;
        assert!(matches!(
            result.status,
            ToolExecutionStatus::Cancelled {
                reason: CancellationReason::RuntimeShutdown,
                ..
            }
        ));
        assert_eq!(fixture.registry.listing(false, 16).matched, 0);
        assert!(fixture.mailbox.select_pending_batch().unwrap().is_none());
        assert_eq!(
            progress.0.lock().expect("progress").as_slice(),
            ["printing"]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn foreground_budget_adopts_a_still_running_command_at_the_deadline() {
        let fixture = registry("conv_5229248d-eb62-70e9-8cd9-7c339ef1e612");
        let (executor, mut started, release) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let cancellation =
            crate::agent::cancellation::AgentCancellation::new(CancellationReason::UserRequested);
        let stage = stage_bash(&fixture, &executor, &cancellation);
        started.wait_for(|started| *started).await.unwrap();
        assert_eq!(fixture.registry.listing(false, 16).matched, 0);
        let result = crate::tools::native::drive_private_bash(
            stage,
            &ForegroundHandoff::new(std::time::Duration::from_millis(30)),
            &cancellation.execution_cancellation(),
            &RecordingProgress,
        )
        .await;
        let [ToolResultContent::Json { value }] = result.content.as_slice() else {
            panic!("expected a JSON launch receipt");
        };
        assert_eq!(value["background_reason"], "foreground_timeout");
        assert_eq!(value["status"], "running");
        assert!(value["full_output_path"].as_str().unwrap().starts_with('/'));
        assert!(value["note"].as_str().unwrap().contains("job_output"));
        assert_eq!(fixture.registry.listing(true, 16).matched, 1);
        assert!(cancellation.request_cancel(CancellationReason::RuntimeShutdown));
        release.send_replace(true);
        let listed = fixture.registry.listing(false, 16);
        let execution_id = listed.snapshots[0].execution_id.clone();
        let settled = fixture
            .registry
            .wait_until_terminal(&execution_id)
            .await
            .unwrap();
        assert_eq!(settled.state, BackgroundLifecycle::Succeeded);
        assert!(fixture.mailbox.select_pending_batch().unwrap().is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_attempt_skips_the_tail_preview_and_rolls_back() {
        let fixture = registry("conv_5229248d-eb62-70e9-8cd9-7c339ef1e618");
        let (executor, _started, release) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let cancellation =
            crate::agent::cancellation::AgentCancellation::new(CancellationReason::UserRequested);
        let mut stage = stage_bash(&fixture, &executor, &cancellation);
        assert!(cancellation.request_cancel(CancellationReason::RuntimeShutdown));
        let attempt_signal = cancellation.signal();
        let outcome = tokio::time::timeout(
            TEST_LIVENESS_GUARD,
            stage.adopt(&attempt_signal, std::time::Duration::ZERO),
        )
        .await
        .expect("the cancelled adoption resolves without the tail exchange")
        .expect("the adoption resolves");
        assert_eq!(outcome, BackgroundDispatchOutcome::RolledBack);
        assert_eq!(fixture.registry.listing(false, 16).matched, 0);
        assert!(fixture.mailbox.select_pending_batch().unwrap().is_none());
        release.send_replace(true);
    }

    #[tokio::test]
    async fn private_bash_checks_attempt_cancellation_before_its_first_physical_poll() {
        let fixture = registry("conv_5229248d-eb62-70e9-8cd9-7c339ef1e614");
        let (executor, started, _release) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let cancellation =
            crate::agent::cancellation::AgentCancellation::new(CancellationReason::UserRequested);
        let stage = stage_bash(&fixture, &executor, &cancellation);

        // This is a current-thread test. The gate was opened, but the runner
        // gets its first opportunity only after the attempt is cancelled.
        assert!(cancellation.request_cancel(CancellationReason::RuntimeShutdown));
        tokio::time::timeout(std::time::Duration::from_secs(5), stage.settled.notified())
            .await
            .expect("the runner settles before the handoff driver is polled");
        assert!(!*started.borrow());
        let result = stage
            .take_result()
            .expect("cancelled before physical entry");
        let result = stage.release_finished(result);
        assert!(matches!(
            result.status,
            ToolExecutionStatus::Cancelled {
                reason: CancellationReason::RuntimeShutdown,
                ..
            }
        ));
        assert_eq!(fixture.registry.listing(false, 16).matched, 0);
        assert!(fixture.mailbox.select_pending_batch().unwrap().is_none());
    }

    #[tokio::test]
    async fn refused_bash_handoff_keeps_the_foreground_settlement_and_output() {
        for status in [
            ToolExecutionStatus::Success,
            ToolExecutionStatus::OutcomeUnknown {
                detail: "external effect could not be confirmed".into(),
            },
        ] {
            let fixture = registry("conv_5229248d-eb62-70e9-8cd9-7c339ef1e615");
            let gate = Arc::new(crate::runtime::types::DurabilityGate::new());
            let hold = gate
                .enter_ownership_commit()
                .expect("park the handoff without taking the registry lock");
            fixture.registry.install_durability_gate(gate.clone());
            let adoption_wait = Arc::new(Notify::new());
            fixture
                .registry
                .notify_on_ownership_wait(adoption_wait.clone());
            let mut completion = success();
            completion.status = status.clone();
            completion.content.push(ToolResultContent::Text(
                crate::message::content::TextBlock {
                    text: "physical result".into(),
                },
            ));
            let (executor, mut started, release) =
                IgnoreCancellationExecutor::new(completion.clone());
            let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
            let cancellation = crate::agent::cancellation::AgentCancellation::new(
                CancellationReason::UserRequested,
            );
            let stage = stage_bash(&fixture, &executor, &cancellation);
            started.wait_for(|started| *started).await.unwrap();
            assert!(stage.take_result().is_none());
            let settled = stage.settled.clone();
            let execution = cancellation.execution_cancellation();
            let handoff = ForegroundHandoff::new(std::time::Duration::ZERO);
            let drive = crate::tools::native::drive_private_bash(
                stage,
                &handoff,
                &execution,
                &RecordingProgress,
            );
            let controller = async {
                adoption_wait.notified().await;
                release.send_replace(true);
                settled.notified().await;
                assert!(cancellation.request_cancel(CancellationReason::RuntimeShutdown));
                drop(hold);
            };
            let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                tokio::join!(drive, controller)
            })
            .await
            .expect("the foreground stage settles after adoption is refused");
            assert_eq!(result.status, status);
            assert_eq!(result.content, completion.content);
            assert_eq!(fixture.registry.listing(false, 16).matched, 0);
            assert!(fixture.mailbox.select_pending_batch().unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn bash_stays_private_when_a_goal_still_holds_the_idle_claim() {
        let fixture = registry("conv_5229248d-eb62-70e9-8cd9-7c339ef1e621");
        let (executor, mut started, release_executor) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let (entered, entrance) = tokio::sync::oneshot::channel();
        let (release_goal, released) = std::sync::mpsc::channel();
        let claiming = fixture.registry.clone();
        let goal = tokio::task::spawn_blocking(move || {
            claiming.with_goal_idle(|| {
                entered.send(()).unwrap();
                let _ = released.recv();
            })
        });
        entrance.await.unwrap();
        let cancellation =
            crate::agent::cancellation::AgentCancellation::new(CancellationReason::UserRequested);
        let mut stage = stage_bash(&fixture, &executor, &cancellation);
        await_test_started(&mut started, "Bash runs during Goal admission").await;
        assert!(matches!(
            stage
                .adopt(&cancellation.signal(), std::time::Duration::ZERO)
                .await,
            Err(super::BackgroundDispatchError::GoalAdmissionInProgress)
        ));
        assert_eq!(fixture.registry.listing(false, 16).matched, 0);
        release_executor.send_replace(true);
        tokio::time::timeout(TEST_LIVENESS_GUARD, stage.settled.notified())
            .await
            .unwrap();
        let result = stage.take_result().expect("foreground settlement");
        assert_eq!(
            stage.release_finished(result).status,
            ToolExecutionStatus::Success
        );
        assert!(fixture.mailbox.select_pending_batch().unwrap().is_none());
        release_goal.send(()).unwrap();
        assert_eq!(goal.await.unwrap(), Some(()));
    }

    #[tokio::test]
    async fn unbound_job_admission_fails_before_native_registration() {
        let fixture = registry("conv_5229248d-eb62-70e9-8cd9-7c339ef1e625");
        let cancellation = crate::runtime::ExecutionCancellation::detached(
            crate::runtime::CancellationSignal::new(),
            CancellationReason::UserRequested,
        );
        let error = fixture
            .registry
            .prepare_native_bash(
                &background_invocation("bash"),
                ToolEnvironment::new(),
                &cancellation,
            )
            .await;
        assert!(
            matches!(error, Err(super::BackgroundDispatchError::Internal(detail)) if detail.contains("supervision"))
        );
        assert!(fixture.registry.state().prepared.is_empty());
        assert!(fixture.registry.job_list().is_err());
    }

    #[tokio::test]
    async fn incomplete_log_keeps_the_preview_and_the_actual_process_outcome() {
        use crate::tools::types::ManagedOutputContinuation;
        let fixture = registry("conv_5229248d-eb62-70e9-8cd9-7c339ef1e627");
        let registry = &fixture.registry;
        registry
            .bind_job_owner(super::AgentId::new("owner"), Vec::new)
            .unwrap();
        let id = ToolExecutionId::new("exec_01900000-0000-7000-8000-000000000098");
        seed_record(registry, id.as_str(), BackgroundLifecycle::Running);
        let ownership = super::background_ownership_event(
            registry.conversation_id.clone(),
            id.clone(),
            &registry.state().records[0],
            chrono::Utc::now(),
        );
        fixture
            .mailbox
            .commit_background_ownership(ownership)
            .unwrap();
        registry.finish(
            &id,
            &ToolExecutionResult {
                status: ToolExecutionStatus::Failed {
                    error: "terminated by signal 15".into(),
                },
                content: vec![ToolResultContent::Json {
                    value: serde_json::json!({"combined":"last line", "signal":15}),
                }],
                managed_output: Some(Box::new(ManagedOutputContinuation::Partial {
                    locator: "/partial.log".into(),
                    diagnostic: "disk full".into(),
                })),
                ..success()
            },
        );
        let output = registry.job_output(JobId::FIRST, None).await.unwrap();
        assert_eq!(output.job.status, super::JobStatus::Failed);
        assert_eq!(output.job.signal.as_deref(), Some("15"));
        assert_eq!(output.job.exit_code, None);
        assert_eq!(output.output, "last line");
        assert!(output.truncated);
        assert_eq!(output.full_output_error.as_deref(), Some("disk full"));
        assert!(output.full_output_path.is_none());
        assert_eq!(
            registry.job_output(JobId::FIRST, None).await.unwrap(),
            output
        );
    }

    #[tokio::test]
    async fn unproven_local_stop_retains_custody_and_never_issues_a_receipt() {
        let fixture = registry("conv_5229248d-eb62-70e9-8cd9-7c339ef1e626");
        let registry = &fixture.registry;
        registry
            .bind_job_owner(super::AgentId::new("owner"), Vec::new)
            .unwrap();
        let id = ToolExecutionId::new("exec_01900000-0000-7000-8000-000000000099");
        seed_record(registry, id.as_str(), BackgroundLifecycle::Running);
        registry.state().records[0].client_output = Some("/unavailable".into());
        registry
            .deliver_runner_result(
                &id,
                ToolExecutionResult {
                    status: ToolExecutionStatus::OutcomeUnknown {
                        detail: "containment unavailable".into(),
                    },
                    ..success()
                },
            )
            .await;
        for _ in 0..2 {
            assert!(matches!(registry.job_kill(JobId::FIRST, None).await,
                Err(super::JobControlError::SettlementUnconfirmed(detail)) if detail == "containment unavailable"));
            let view = registry.job_output(JobId::FIRST, None).await.unwrap();
            assert_eq!(view.job.status, super::JobStatus::Stopping);
            assert_eq!(view.job.detail.as_deref(), Some("containment unavailable"));
            assert!(view.job.finished_at.is_none());
            assert!(view.full_output_error.is_some());
            assert!(view.full_output_path.is_none());
            assert!(registry.snapshot(&id).unwrap().result.is_none());
            assert_eq!(registry.abandoned_publications(), std::slice::from_ref(&id));
            assert!(fixture.mailbox.select_pending_batch().unwrap().is_none());
        }
    }

    /// The shared stale-owner prologue of the first-poll regression tests.
    ///
    /// A staged private Bash runner wakes at the released stage gate,
    /// snapshots the live attempt owner, and parks at the async first-poll
    /// boundary before its first executor poll. The adoption then commits
    /// durably while the runner is parked, and the retired attempt is
    /// cancelled — the exact post-promotion teardown order. The runner
    /// stays parked until the caller resumes the gate after its own
    /// parked-state assertions.
    struct ParkedAdoption {
        first_poll: Arc<FirstPollGate>,
        execution_id: ToolExecutionId,
    }

    async fn adopt_while_runner_is_parked(
        fixture: &TestRegistry,
        executor: &Arc<dyn ToolExecutor>,
    ) -> ParkedAdoption {
        let first_poll = Arc::new(FirstPollGate::default());
        fixture.registry.install_first_poll_hook(first_poll.clone());
        let cancellation =
            crate::agent::cancellation::AgentCancellation::new(CancellationReason::UserRequested);
        let mut stage = stage_bash(fixture, executor, &cancellation);
        tokio::time::timeout(TEST_LIVENESS_GUARD, first_poll.wait_entered())
            .await
            .expect("the runner reached the first-poll boundary");

        // The foreground budget expires while the runner is parked: the
        // ownership transfer commits durably and publishes the Job.
        let attempt_signal = cancellation.signal();
        let outcome = stage
            .adopt(&attempt_signal, std::time::Duration::ZERO)
            .await
            .expect("the adoption resolves");
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
            panic!("the parked runner must not block the ownership transfer")
        };
        // The retiring attempt is cancelled after the transfer — the exact
        // stale-owner trigger — while the runner is still parked.
        assert!(cancellation.request_cancel(CancellationReason::RuntimeShutdown));
        ParkedAdoption {
            first_poll,
            execution_id,
        }
    }

    /// The stale-owner regression: the ownership transfer commits and the
    /// retired attempt is cancelled while the runner is parked between its
    /// cached-owner snapshot and its first executor poll. Once released,
    /// the already-adopted operation must still physically start and settle
    /// under Job authority instead of retiring the accepted Job as
    /// `Cancelled` without ever running.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn adopted_stage_still_starts_after_the_retired_attempt_is_cancelled() {
        let fixture = registry("conv_5229248d-eb62-70e9-8cd9-7c339ef1e616");
        let (executor, mut started, release) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let parked = adopt_while_runner_is_parked(&fixture, &executor).await;
        assert!(
            !*started.borrow(),
            "no executor poll exists at the parked first-poll boundary"
        );
        assert_eq!(fixture.registry.listing(false, 16).matched, 1);
        assert_eq!(
            fixture
                .registry
                .snapshot(&parked.execution_id)
                .unwrap()
                .state,
            BackgroundLifecycle::Starting,
            "a handoff before the first poll does not manufacture a process start"
        );
        parked.first_poll.resume();

        await_test_started(&mut started, "the adopted runner still physically starts").await;
        release.send_replace(true);
        let terminal = wait_for_terminal(&fixture, &parked.execution_id).await;
        assert_eq!(terminal.state, BackgroundLifecycle::Succeeded);
        let batch = fixture
            .mailbox
            .select_pending_batch()
            .expect("select")
            .expect("a terminal inbound is published");
        assert_eq!(
            batch.items().len(),
            1,
            "exactly one terminal pending inbound exists"
        );
    }

    /// Post-promotion cancellation independence before the first poll: the
    /// adopted Job records its own cancellation while the runner is still
    /// parked, so the operation never physically starts and settles
    /// `Cancelled` under the Job's recorded cause and start frontier —
    /// never the stale attempt's reason.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn adopted_stage_settles_under_job_owned_cancellation() {
        let fixture = registry("conv_5229248d-eb62-70e9-8cd9-7c339ef1e617");
        let (started_tx, started) = watch::channel(false);
        let executor: Arc<dyn ToolExecutor> = Arc::new(PrintingExecutor {
            started: started_tx,
        });
        let parked = adopt_while_runner_is_parked(&fixture, &executor).await;

        // The Job authority — not the retired attempt — owns cancellation
        // of the transferred execution, already before the first executor
        // poll.
        let cancelling = fixture
            .registry
            .cancel_with_reason(&parked.execution_id, CancellationReason::UserRequested)
            .expect("the adopted Job remains cancellable");
        assert_eq!(cancelling.state, BackgroundLifecycle::Cancelling);
        parked.first_poll.resume();

        let terminal = wait_for_terminal(&fixture, &parked.execution_id).await;
        assert_eq!(terminal.state, BackgroundLifecycle::Cancelled);
        assert!(
            !*started.borrow(),
            "a Job cancelled before the first poll never physically starts"
        );
        let Some(result) = terminal.result else {
            panic!("a cancelled Job retains its terminal result")
        };
        assert_eq!(
            result.status,
            ToolExecutionStatus::Cancelled {
                reason: CancellationReason::UserRequested,
                phase: crate::tools::types::ToolCancellationPhase::BeforeStart,
            },
            "the Job's recorded cause and start frontier win, not the retired attempt's RuntimeShutdown"
        );
        let batch = fixture
            .mailbox
            .select_pending_batch()
            .expect("select")
            .expect("a terminal inbound is published");
        assert_eq!(
            batch.items().len(),
            1,
            "exactly one terminal pending inbound exists"
        );
    }

    // --- The background domain's own bounded discovery read model (#180) ---
    //
    // These prove the read model directly against the registry's own record
    // vector: ordering, filtering, counting, and bounding involve no runner,
    // no process, and no settlement. The listing type is the background
    // domain's own — nothing here names the model-facing `execution`
    // control plane.

    /// Seeds one synthetic record in allocation order, so listing order can
    /// be asserted against a known allocation sequence.
    fn seed_record(
        registry: &ConversationBackgroundRegistry,
        id: &str,
        lifecycle: BackgroundLifecycle,
    ) {
        let execution_id = ToolExecutionId::new(id);
        let mut state = registry.state();
        let index = state.records.len();
        let job_id = JobId::new(JobId::FIRST.get() + index as u64).unwrap();
        state.jobs.insert(job_id, index);
        state.records.push(BackgroundRecord {
            terminal_order: None,
            client_output: None,
            observation_layout: Arc::default(),
            bash: None,
            executor_started: lifecycle != BackgroundLifecycle::Starting,
            execution_id: execution_id.clone(),
            job_id: Some(job_id),
            invocation_id: crate::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new(format!("call-{id}")),
            },
            unconfirmed: None,
            started_at: None,
            finished_at: None,
            tool_id: std::sync::Arc::new(ToolId::new("tool-bash")),
            tool_name: "bash".into(),
            lifecycle,
            cancellation: crate::runtime::cancellation::CancellationSignal::new(),
            cancel_reason: None,
            progress: None,
            result: None,
            pending_terminal: None,
            publication_abandoned: false,
            notification: NotificationState::Pending,
        });
        if lifecycle.is_terminal() {
            state.record_terminal_order(index);
        }
        state.index.insert(execution_id, index);
    }

    fn listed_ids(listing: &BackgroundExecutionListing) -> Vec<String> {
        listing
            .snapshots
            .iter()
            .map(|snapshot| snapshot.execution_id.to_string())
            .collect()
    }

    #[test]
    fn t15_t20_native_job_pages_share_immutable_bodies_and_release_semantic_lock_before_read() {
        let plane = registry("conv_3b3799ec-ed96-703a-86e9-da36ce2518b9");
        for index in 0..73 {
            seed_record(
                &plane.registry,
                &format!("exec_00000000-0000-7000-8000-{index:012x}"),
                BackgroundLifecycle::Running,
            );
        }
        let mut result = success();
        result.content.push(ToolResultContent::Text(
            crate::message::content::TextBlock {
                text: "x".repeat(4 * 1024 * 1024),
            },
        ));
        let result = Arc::new(result);
        {
            let mut state = plane.registry.state();
            state.records[72].lifecycle = BackgroundLifecycle::Succeeded;
            state.records[72].result = Some(result.clone());
        }
        let cut = plane.registry.observation_cut();
        assert_eq!(cut.total, 73);
        let page = plane.registry.observation_sources_page(cut, 0, 32).unwrap();
        assert_eq!(page.items.len(), 32);
        assert_eq!(page.next_offset, Some(32));
        assert!(
            Arc::ptr_eq(page.items[0].result.as_ref().unwrap(), &result),
            "native page must share the original result allocation"
        );
        let next = plane
            .registry
            .observation_sources_page(cut, 32, 32)
            .unwrap();
        assert_eq!(next.next_offset, Some(64));
        let last = plane
            .registry
            .observation_sources_page(cut, 64, 32)
            .unwrap();
        assert_eq!(last.items.len(), 9);
        assert!(last.next_offset.is_none());
        let head = ToolExecutionId::new("exec_00000000-0000-7000-8000-000000000048");
        assert_eq!(plane.registry.observation_ordinal(cut, &head).unwrap(), 0);
        plane
            .registry
            .with_observation_value_by_id(cut, &head, |view| {
                assert_eq!(view.result.unwrap().content, result.content);
                assert!(plane.registry.inner.try_lock().is_ok());
            })
            .unwrap();
        let id = ToolExecutionId::new("exec_00000000-0000-7000-8000-000000000047");
        assert_eq!(plane.registry.observation_ordinal(cut, &id).unwrap(), 1);
        plane
            .registry
            .with_observation_value(cut, 0, |view| {
                assert!(
                    plane.registry.inner.try_lock().is_ok(),
                    "field encoding cannot hold the execution owner mutex"
                );
                assert_eq!(view.state, BackgroundLifecycle::Succeeded);
                assert_eq!(view.result.unwrap().content, result.content);
                plane.registry.cancel(&id).unwrap();
                assert_eq!(
                    view.state,
                    BackgroundLifecycle::Succeeded,
                    "captured original value stays stable across later mutation"
                );
            })
            .unwrap();
        assert!(plane.registry.observation_sources_page(cut, 0, 1).is_err());
        assert_eq!(
            plane.registry.observation_cut().generation,
            cut.generation + 1
        );
        assert_eq!(
            plane.registry.snapshot(&id).unwrap().state,
            BackgroundLifecycle::Cancelling
        );
    }

    #[test]
    fn t08_t15_t20_large_job_tool_identity_uses_original_shared_source_and_fenced_cut() {
        let plane = registry("conv_f4f26572-4f0f-7cad-9acf-52279157c354");
        let id = "exec_31b5b0a3-9794-736a-bb81-95ea970c46bc";
        seed_record(&plane.registry, id, BackgroundLifecycle::Running);
        let original = Arc::new(ToolId::new(format!("\u{feff}{}", "水🙂".repeat(400_000))));
        {
            let mut state = plane.registry.state();
            state.records[0].tool_id = original.clone();
        }
        let cut = plane.registry.observation_cut();
        let page = plane.registry.observation_sources_page(cut, 0, 1).unwrap();
        let captured = page.items[0].clone();
        assert!(Arc::ptr_eq(&captured.tool_id, &original));
        captured.with_value(|value| {
            let header = crate::runtime_client::projection::views::background_source_view(value);
            assert!(header.tool_id.is_none());
            assert!(header.deferred_fields.contains(&vec!["tool_id".into()]));
            assert!(serde_json::to_vec(&header).unwrap().len() < 1024);
        });
        let (captured_tx, captured_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let registry = &plane.registry;
            let captured = &captured;
            let original = &original;
            let reader = scope.spawn(move || {
                assert!(registry.inner.try_lock().is_ok());
                captured_tx.send(()).unwrap();
                resume_rx.recv().unwrap();
                let text = captured.direct_text(&["tool_id".into()]).unwrap();
                let offset = u64::try_from(text.len() - 65_536).unwrap();
                let chunk = rustx_durable::read_layout::text_chunk(text, offset, 65_536).unwrap();
                assert_eq!(
                    chunk.bytes,
                    original.as_str().as_bytes()[text.len() - 65_536..]
                );
                assert_eq!(chunk.readable_end, u64::try_from(text.len()).unwrap());
                assert!(chunk.next_offset.is_none());
            });
            captured_rx.recv().unwrap();
            plane.registry.cancel(&ToolExecutionId::new(id)).unwrap();
            assert!(plane.registry.observation_sources_page(cut, 0, 1).is_err());
            resume_tx.send(()).unwrap();
            reader.join().unwrap();
        });
        assert!(Arc::ptr_eq(&captured.tool_id, &original));
    }

    #[test]
    fn t14_t18_job_native_read_errors_preserve_source_cut_and_range() {
        use crate::runtime::identity::{ObservationCollectionCut, ObservationCollectionReadError};
        let plane = registry("conv_3b3799ec-ed96-703a-86e9-da36ce2518b9");
        let id = ToolExecutionId::new("exec_00000000-0000-7000-8000-000000000048");
        let cut = plane.registry.observation_cut();
        assert!(matches!(
            plane.registry.observation_sources_page(cut, 1, 1),
            Err(ObservationCollectionReadError::InvalidRequest(_))
        ));
        assert!(matches!(
            plane
                .registry
                .with_observation_value_by_id(cut, &id, |_| ()),
            Err(ObservationCollectionReadError::Unavailable(_))
        ));
        assert!(matches!(
            plane.registry.observation_sources_page(
                ObservationCollectionCut {
                    generation: cut.generation + 1,
                    ..cut
                },
                0,
                1
            ),
            Err(ObservationCollectionReadError::CutExpired)
        ));
        plane.registry.state().observation_generation = u64::MAX;
        let exhausted = plane.registry.observation_cut();
        assert!(matches!(
            plane.registry.observation_sources_page(exhausted, 0, 1),
            Err(ObservationCollectionReadError::Unavailable(_))
        ));
    }

    /// The registry's authoritative order is its own allocation order,
    /// reversed: the most recently allocated execution first.
    #[test]
    fn background_listing_is_newest_first_in_the_registrys_allocation_order() {
        let plane = registry("conv_3b3799ec-ed96-703a-86e9-da36ce2518b9");
        for id in [
            "exec_00000000-0000-7000-8000-000000000063",
            "exec_00000000-0000-7000-8000-000000000062",
            "exec_00000000-0000-7000-8000-000000000061",
        ] {
            seed_record(&plane.registry, id, BackgroundLifecycle::Running);
        }

        let listing = plane.registry.listing(false, 16);

        assert_eq!(
            listed_ids(&listing),
            vec![
                "exec_00000000-0000-7000-8000-000000000061",
                "exec_00000000-0000-7000-8000-000000000062",
                "exec_00000000-0000-7000-8000-000000000063"
            ]
        );
        assert_eq!(listing.matched, 3);
    }

    #[test]
    fn background_listing_enforces_the_domain_limit_with_honest_metadata() {
        let plane = registry("conv_3b3799ec-ed96-703a-86e9-da36ce2518b9");
        for index in 0..super::MAX_JOB_LIST_LIMIT + 3 {
            seed_record(
                &plane.registry,
                &format!("exec_00000000-0000-7000-8000-{index:012x}"),
                BackgroundLifecycle::Running,
            );
        }
        let listing = plane.registry.listing(false, usize::MAX);
        assert_eq!(listing.limit, super::MAX_JOB_LIST_LIMIT);
        assert_eq!(listing.returned, super::MAX_JOB_LIST_LIMIT);
        assert_eq!(listing.matched, super::MAX_JOB_LIST_LIMIT + 3);
        assert!(listing.truncated);
        assert_eq!(
            listed_ids(&listing).first().unwrap(),
            "exec_00000000-0000-7000-8000-000000000042"
        );
        assert_eq!(
            listed_ids(&listing).last().unwrap(),
            "exec_00000000-0000-7000-8000-000000000003"
        );
    }

    #[test]
    fn job_pages_preserve_membership_while_admissions_and_terminals_advance() {
        let id = |i: usize| format!("exec_00000000-0000-7000-8000-{i:012x}");
        for count in [0, 64, 65, 128, 129, 257] {
            for active_only in [false, true] {
                let plane = registry("conv_3b3799ec-ed96-703a-86e9-da36ce2518b9");
                let jobs = &plane.registry;
                for i in 0..count {
                    seed_record(jobs, &id(i), BackgroundLifecycle::Running);
                    if active_only && i % 2 == 0 {
                        seed_record(jobs, &id(1000 + i), BackgroundLifecycle::Succeeded);
                    }
                }
                let mut page = jobs.listing_page(active_only, None).unwrap();
                let mut seen = Vec::new();
                loop {
                    assert_eq!(page.matched, count);
                    assert_eq!(page.returned, (count - seen.len()).min(64));
                    assert_eq!(page.limit, 64);
                    assert_eq!(page.truncated, page.next_cursor.is_some());
                    seen.extend(listed_ids(&page));
                    let Some(cursor) = page.next_cursor.as_deref() else {
                        break;
                    };
                    assert!(seen.len() < count);
                    seed_record(jobs, &id(2000 + seen.len()), BackgroundLifecycle::Running);
                    if seen.len() == 64 {
                        jobs.finish(&ToolExecutionId::new(id(0)), &success());
                    }
                    page = jobs.listing_page(active_only, Some(cursor)).unwrap();
                }
                assert_eq!(seen, (0..count).rev().map(id).collect::<Vec<_>>());
                if count > 64 {
                    assert_eq!(
                        page.snapshots.last().unwrap().state,
                        BackgroundLifecycle::Succeeded
                    );
                    let fresh = jobs.listing_page(active_only, None).unwrap();
                    assert_eq!(
                        fresh.matched,
                        count + (count - 1) / 64 - usize::from(active_only)
                    );
                    assert_ne!(listed_ids(&fresh)[0], seen[0]);
                }
            }
        }
    }

    #[test]
    fn job_cursor_rejects_wrong_registry_filter_and_corruption() {
        let first = registry("conv_3b3799ec-ed96-703a-86e9-da36ce2518b9");
        let other = registry("conv_cfa2065c-060d-7e05-9af5-4453f632beb2");
        for jobs in [&first.registry, &other.registry] {
            for i in 0..65 {
                seed_record(
                    jobs,
                    &format!("exec_00000000-0000-7000-8000-{i:012x}"),
                    BackgroundLifecycle::Running,
                );
            }
        }
        let cursor = first
            .registry
            .listing_page(false, None)
            .unwrap()
            .next_cursor
            .unwrap();
        assert!(other.registry.listing_page(false, Some(&cursor)).is_err());
        assert!(first.registry.listing_page(true, Some(&cursor)).is_err());
        for invalid in [String::new(), format!("{cursor}A"), "a".repeat(256)] {
            assert!(first.registry.listing_page(false, Some(&invalid)).is_err());
        }
        let last = first.registry.listing_page(false, Some(&cursor)).unwrap();
        assert_eq!(
            last,
            first.registry.listing_page(false, Some(&cursor)).unwrap()
        );
    }

    /// `active_only` is the domain's own lifecycle classification, under
    /// which `PublishingTerminal` is still active.
    #[test]
    fn background_listing_active_only_uses_the_domains_own_classification() {
        let plane = registry("conv_cfa2065c-060d-7e05-9af5-4453f632beb2");
        seed_record(
            &plane.registry,
            "exec_00000000-0000-7000-8000-000000000063",
            BackgroundLifecycle::Starting,
        );
        seed_record(
            &plane.registry,
            "exec_00000000-0000-7000-8000-000000000062",
            BackgroundLifecycle::Succeeded,
        );
        seed_record(
            &plane.registry,
            "exec_00000000-0000-7000-8000-000000000061",
            BackgroundLifecycle::PublishingTerminal,
        );
        seed_record(
            &plane.registry,
            "exec_00000000-0000-7000-8000-000000000060",
            BackgroundLifecycle::Cancelled,
        );
        seed_record(
            &plane.registry,
            "exec_00000000-0000-7000-8000-00000000005f",
            BackgroundLifecycle::Cancelling,
        );

        assert_eq!(
            listed_ids(&plane.registry.listing(true, 16)),
            vec![
                "exec_00000000-0000-7000-8000-00000000005f",
                "exec_00000000-0000-7000-8000-000000000061",
                "exec_00000000-0000-7000-8000-000000000063"
            ]
        );
        assert_eq!(
            listed_ids(&plane.registry.listing(false, 16)),
            vec![
                "exec_00000000-0000-7000-8000-00000000005f",
                "exec_00000000-0000-7000-8000-000000000060",
                "exec_00000000-0000-7000-8000-000000000061",
                "exec_00000000-0000-7000-8000-000000000062",
                "exec_00000000-0000-7000-8000-000000000063"
            ]
        );
    }

    /// `matched` counts every matching record before the bound, and the
    /// materialized prefix stays finite — so a caller can report truncation
    /// without the registry ever building an unbounded response.
    #[test]
    fn background_listing_counts_matches_before_its_materialization_bound() {
        let plane = registry("conv_6ea98e8f-3661-7844-a0aa-a982c3fc2d79");
        for ordinal in 1..=9 {
            let lifecycle = if ordinal % 3 == 0 {
                BackgroundLifecycle::Succeeded
            } else {
                BackgroundLifecycle::Running
            };
            seed_record(
                &plane.registry,
                &format!("exec_00000000-0000-7000-8000-{:012x}", 100 - ordinal),
                lifecycle,
            );
        }

        let all = plane.registry.listing(false, 2);
        assert_eq!(all.matched, 9);
        assert_eq!(
            listed_ids(&all),
            vec![
                "exec_00000000-0000-7000-8000-00000000005b",
                "exec_00000000-0000-7000-8000-00000000005c"
            ]
        );

        let active = plane.registry.listing(true, 3);
        assert_eq!(active.matched, 6);
        assert_eq!(
            listed_ids(&active),
            vec![
                "exec_00000000-0000-7000-8000-00000000005c",
                "exec_00000000-0000-7000-8000-00000000005d",
                "exec_00000000-0000-7000-8000-00000000005f"
            ]
        );

        // A zero bound still reports the whole matching population.
        let none = plane.registry.listing(false, 0);
        assert_eq!(
            none.snapshots,
            [] as [crate::tools::background::BackgroundExecutionSnapshot; 0]
        );
        assert_eq!(none.matched, 9);
    }

    /// Listing is a pure read: it changes no lifecycle and no settlement.
    #[test]
    fn background_listing_mutates_neither_lifecycle_nor_settlement() {
        let plane = registry("conv_7262a935-6df4-75f3-952f-fde907534948");
        seed_record(
            &plane.registry,
            "exec_00000000-0000-7000-8000-000000000063",
            BackgroundLifecycle::Running,
        );
        seed_record(
            &plane.registry,
            "exec_00000000-0000-7000-8000-000000000062",
            BackgroundLifecycle::PublishingTerminal,
        );
        let before = plane.registry.all_snapshots();
        let notifications_before: Vec<NotificationState> = plane
            .registry
            .state()
            .records
            .iter()
            .map(|record| record.notification)
            .collect();

        for _ in 0..3 {
            let _ = plane.registry.listing(false, 16);
            let _ = plane.registry.listing(true, 1);
        }

        assert_eq!(plane.registry.all_snapshots(), before);
        // No settlement candidate is claimed and no terminal notification
        // advances: a listing is not a settlement boundary.
        let state = plane.registry.state();
        assert!(
            state.records.iter().all(|record| {
                record.pending_terminal.is_none() && !record.publication_abandoned
            })
        );
        assert_eq!(
            state
                .records
                .iter()
                .map(|record| record.notification)
                .collect::<Vec<_>>(),
            notifications_before
        );
    }

    fn background_invocation(tool: &str) -> ToolInvocation {
        ToolInvocation {
            id: crate::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("call-1"),
            },
            tool_id: ToolId::new(format!("tool-{tool}")),
            tool_name: tool.to_owned(),
            mode: ToolInvocationMode::Background,
            arguments: serde_json::json!({}),
        }
    }

    struct TestRegistry {
        registry: ConversationBackgroundRegistry,
        mailbox: ConversationInboundMailbox,
        // Declared LAST: fields drop in declaration order, so the registry
        // and its handles drop before the temporary directory is removed.
        _dir: tempfile::TempDir,
    }

    fn registry(conversation_id: &str) -> TestRegistry {
        let dir = tempfile::tempdir().expect("temp dir");
        let workspace_root = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace_root).expect("workspace");
        let artifacts = dir.path().join("artifacts");
        let conversation = ConversationId::new(conversation_id);
        let mailbox = ConversationInboundMailbox::new(conversation.clone());
        let registry = ConversationBackgroundRegistry::new(
            conversation.clone(),
            BackgroundResources {
                mailbox: mailbox.clone(),
                workspace: Workspace::new(&workspace_root).expect("workspace"),
                artifacts: ArtifactStore::new(conversation.clone(), &artifacts).expect("artifacts"),
                tool_output: crate::tools::managed_output::ManagedToolOutput::new(
                    conversation,
                    artifacts.join("tool-output"),
                )
                .expect("managed tool output"),
                clock: Arc::new(crate::runtime::SystemClock),
                event_sink: None,
            },
        );
        TestRegistry {
            registry,
            mailbox,
            _dir: dir,
        }
    }

    /// A background registry over an explicit file-backed durable store, so a
    /// test can inject acceptance faults and reopen the database.
    struct FileRegistry {
        _dir: tempfile::TempDir,
        registry: ConversationBackgroundRegistry,
        store: Arc<crate::durable::SqliteConversationStore>,
        store_path: std::path::PathBuf,
    }

    impl FileRegistry {
        fn store_path(&self) -> &std::path::Path {
            &self.store_path
        }
    }

    fn file_registry(conversation_id: &str) -> FileRegistry {
        let dir = tempfile::tempdir().expect("temp dir");
        let workspace_root = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace_root).expect("workspace");
        let artifacts = dir.path().join("artifacts");
        std::fs::create_dir_all(&artifacts).expect("artifacts");
        let conversation = ConversationId::new(conversation_id);
        let store_path = artifacts.join("inbound.db");
        let store = Arc::new(
            crate::durable::SqliteConversationStore::open(conversation.clone(), &store_path)
                .expect("store"),
        );
        let mailbox = ConversationInboundMailbox::over_store(store.clone());
        let registry = ConversationBackgroundRegistry::new(
            conversation.clone(),
            BackgroundResources {
                mailbox,
                workspace: Workspace::new(&workspace_root).expect("workspace"),
                artifacts: ArtifactStore::new(conversation.clone(), &artifacts).expect("artifacts"),
                tool_output: crate::tools::managed_output::ManagedToolOutput::new(
                    conversation,
                    artifacts.join("tool-output"),
                )
                .expect("managed tool output"),
                clock: Arc::new(crate::runtime::SystemClock),
                event_sink: None,
            },
        );
        FileRegistry {
            _dir: dir,
            registry,
            store,
            store_path,
        }
    }

    /// An executor that waits for durable release state and then returns a
    /// fixed result, deliberately ignoring the cancellation signal.
    struct IgnoreCancellationExecutor {
        started: watch::Sender<bool>,
        release: watch::Sender<bool>,
        result: ToolExecutionResult,
    }

    impl IgnoreCancellationExecutor {
        fn new(result: ToolExecutionResult) -> (Self, watch::Receiver<bool>, watch::Sender<bool>) {
            let (started, started_rx) = watch::channel(false);
            let (release, _release_rx) = watch::channel(false);
            (
                Self {
                    started,
                    release: release.clone(),
                    result,
                },
                started_rx,
                release,
            )
        }
    }

    impl ToolExecutor for IgnoreCancellationExecutor {
        fn start<'a>(
            &'a self,
            _invocation: ToolInvocation,
            context: ToolExecutionContext<'a>,
        ) -> crate::tools::executor::ToolExecutionHandle<'a> {
            let started = self.started.clone();
            let mut release = self.release.subscribe();
            let result = self.result.clone();
            crate::tools::executor::ToolExecutionHandle::settled_by_operation(
                Box::pin(async move {
                    started.send_replace(true);
                    release
                        .wait_for(|released| *released)
                        .await
                        .expect("release channel stays open");
                    result
                }),
                context.cancellation.clone(),
            )
        }

        fn progress_capability(&self) -> ToolProgressCapability {
            ToolProgressCapability::None
        }
    }

    fn prepare(
        fixture: &TestRegistry,
        executor: &Arc<dyn ToolExecutor>,
    ) -> super::PreparedBackgroundDispatch {
        fixture
            .registry
            .prepare_dispatch(
                &background_invocation("bash"),
                executor,
                ToolEnvironment::new(),
            )
            .expect("prepare")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn parked_goal_idle_callback_releases_mutex_and_excludes_job_preparation() {
        let fixture = registry("conv_5229248d-eb62-70e9-8cd9-7c339ef1e603");
        let settled_id = ToolExecutionId::new("exec_00000000-0000-7000-8000-000000000063");
        seed_record(
            &fixture.registry,
            settled_id.as_str(),
            BackgroundLifecycle::Succeeded,
        );
        let (executor, mut started, release_executor) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let (entered, entrance) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        let claiming = fixture.registry.clone();
        let goal = tokio::task::spawn_blocking(move || {
            claiming.with_goal_idle(|| {
                entered.send(()).unwrap();
                released.recv().unwrap();
                "Goal callback completed"
            })
        });
        entrance.await.unwrap();

        // The callback is parked at the real Goal idle frontier. Registry reads,
        // cancellation and admission refusal must finish before it is released.
        let observing = fixture.registry.clone();
        let preparing = executor.clone();
        let controls = tokio::task::spawn_blocking(move || {
            assert_eq!(observing.listing(false, 1).matched, 1);
            assert_eq!(
                observing.cancel(&settled_id).unwrap().state,
                BackgroundLifecycle::Succeeded
            );
            assert!(observing.configuration_busy());
            assert_eq!(
                observing.with_goal_idle(|| panic!("claim is exclusive")),
                None::<()>
            );
            assert!(matches!(
                observing.prepare_dispatch(
                    &background_invocation("bash"),
                    &preparing,
                    ToolEnvironment::new()
                ),
                Err(super::BackgroundDispatchError::GoalAdmissionInProgress)
            ));
            assert!(observing.state().prepared.is_empty());
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), controls)
            .await
            .expect("parked Goal callback cannot hold the registry mutex")
            .unwrap();
        assert!(!*started.borrow());
        release.send(()).unwrap();
        assert_eq!(goal.await.unwrap(), Some("Goal callback completed"));

        let prepared = prepare(&fixture, &executor);
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = fixture
            .registry
            .commit_dispatch(prepared, &crate::runtime::CancellationSignal::new())
            .unwrap()
        else {
            panic!("Job may commit once Goal claim releases")
        };
        started.wait_for(|started| *started).await.unwrap();
        release_executor.send_replace(true);
        fixture
            .registry
            .wait_until_terminal(&execution_id)
            .await
            .unwrap();
        assert_eq!(fixture.registry.with_goal_idle(|| true), Some(true));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prepared_job_excludes_goal_idle_until_rollback_or_terminal_settlement() {
        let fixture = registry("conv_5229248d-eb62-70e9-8cd9-7c339ef1e603");
        let (executor, mut started, release) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let rolled_back = prepare(&fixture, &executor);
        assert_eq!(
            fixture
                .registry
                .with_goal_idle(|| panic!("private owner is not idle")),
            None::<()>
        );
        let wake = fixture.mailbox.wake();
        let admission = wake.notified();
        tokio::pin!(admission);
        assert!(futures_util::poll!(&mut admission).is_pending());
        drop(rolled_back);
        assert!(
            futures_util::poll!(&mut admission).is_ready(),
            "private rollback must wake the blocked idle decision"
        );
        assert_eq!(fixture.registry.with_goal_idle(|| true), Some(true));
        let prepared = prepare(&fixture, &executor);
        assert_eq!(
            fixture
                .registry
                .with_goal_idle(|| panic!("private owner is not idle")),
            None::<()>
        );
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = fixture
            .registry
            .commit_dispatch(prepared, &crate::runtime::CancellationSignal::new())
            .unwrap()
        else {
            panic!("accepted")
        };
        started.wait_for(|started| *started).await.unwrap();
        assert_eq!(
            fixture
                .registry
                .with_goal_idle(|| panic!("active Job is not idle")),
            None::<()>
        );
        release.send_replace(true);
        fixture
            .registry
            .wait_until_terminal(&execution_id)
            .await
            .unwrap();
        assert_eq!(fixture.registry.with_goal_idle(|| true), Some(true));
    }

    #[test]
    fn goal_idle_callback_unwind_releases_claim_without_poisoning_registry() {
        let fixture = registry("conv_5229248d-eb62-70e9-8cd9-7c339ef1e603");
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = fixture
                    .registry
                    .with_goal_idle(|| panic!("callback failed"));
            }))
            .is_err()
        );
        assert!(!fixture.registry.configuration_busy());
        assert_eq!(fixture.registry.with_goal_idle(|| true), Some(true));
    }

    /// A dispatch commit on a registry whose mailbox is bound to an
    /// inactive conversation runtime is refused typed (Issue #61): no
    /// published record, no accepted result, and the runner never begins —
    /// the prepared dispatch rolls back completely. The shared lifecycle's
    /// activation transition restores normal dispatch.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn commit_is_refused_while_the_owning_runtime_is_inactive() {
        let fixture = registry("conv_5229248d-eb62-70e9-8cd9-7c339ef1e603");
        let (executor, mut started, release) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        // Claim the registry's mailbox exactly as
        // `ConversationRuntime::new` does: the ownership transfer binds
        // the mailbox with a fresh Inactive shared lifecycle.
        let lifecycle = crate::runtime::types::ConversationLifecycle::new();
        fixture.mailbox.bind_inactive(&lifecycle);

        let prepared = prepare(&fixture, &executor);
        let refused = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect_err("a runtime-owned commit before activation is refused");
        assert_eq!(
            refused,
            super::BackgroundDispatchError::ConversationInactive {
                conversation_id: ConversationId::new("conv_5229248d-eb62-70e9-8cd9-7c339ef1e603"),
            }
        );
        assert_eq!(
            fixture.registry.all_snapshots().len(),
            0,
            "the refused commit published no record"
        );
        assert!(!*started.borrow(), "the rolled-back runner never began");

        // Activation (the shared lifecycle transition) restores normal
        // dispatch.
        assert!(lifecycle.activate(), "the first activation wins");
        let prepared = prepare(&fixture, &executor);
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("dispatch commits after activation")
        else {
            panic!("accepted");
        };
        await_test_started(&mut started, "the post-activation runner starts").await;
        release.send_replace(true);
        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(
            terminal.state,
            BackgroundLifecycle::Succeeded,
            "the post-activation execution settles normally"
        );
    }

    /// Cancellation observable at the ownership-commit boundary rolls the
    /// prepared dispatch back: no published record, no accepted result, and
    /// the runner never begins. The test parks the commit exactly between
    /// lock acquisition and the deciding cancellation observation, so the
    /// race is proven without timing assumptions.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancellation_observable_at_the_commit_boundary_rolls_back() {
        let fixture = registry("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
        let (executor, mut started, _release) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let prepared = prepare(&fixture, &executor);
        let attempt_cancellation = crate::runtime::cancellation::CancellationSignal::new();
        let hook = Arc::new(CommitBoundaryHook::default());
        fixture.registry.install_commit_boundary_hook(hook.clone());

        let registry = fixture.registry.clone();
        let attempt_for_task = attempt_cancellation.clone();
        let commit_task = tokio::task::spawn_blocking(move || {
            registry
                .commit_dispatch(prepared, &attempt_for_task)
                .expect("the commit returns an outcome")
        });
        // The commit is parked inside its critical section: the deciding
        // cancellation observation is next. The hook interactions run on
        // the blocking pool so no tokio worker thread is ever blocked.
        let entered = {
            let hook = hook.clone();
            tokio::task::spawn_blocking(move || hook.wait_entered())
        };
        entered.await.expect("commit boundary entered");
        attempt_cancellation.cancel();
        let proceed = {
            let hook = hook.clone();
            tokio::task::spawn_blocking(move || hook.proceed())
        };
        proceed.await.expect("commit boundary released");
        let outcome = commit_task.await.expect("commit task returns an outcome");
        assert_eq!(
            outcome,
            BackgroundDispatchOutcome::RolledBack,
            "cancellation observable at the boundary means no accepted result"
        );
        assert_eq!(
            fixture.registry.all_snapshots().len(),
            0,
            "no detached execution is published"
        );
        let started_outcome = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            started.wait_for(|started| *started),
        )
        .await;
        assert!(
            !matches!(started_outcome, Ok(Ok(_))),
            "the rolled-back runner must never begin"
        );
    }

    /// Ownership committed at the boundary is never reclaimable: after the
    /// commit completes, a later attempt cancellation cannot stop the
    /// conversation-owned runner.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn commit_wins_and_later_attempt_cancellation_cannot_reclaim() {
        let fixture = registry("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
        let (executor, mut started, release) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let prepared = prepare(&fixture, &executor);
        let attempt_cancellation = crate::runtime::cancellation::CancellationSignal::new();
        let hook = Arc::new(CommitBoundaryHook::default());
        fixture.registry.install_commit_boundary_hook(hook.clone());

        let registry = fixture.registry.clone();
        let attempt_for_task = attempt_cancellation.clone();
        let commit_task = tokio::task::spawn_blocking(move || {
            registry
                .commit_dispatch(prepared, &attempt_for_task)
                .expect("the commit returns an outcome")
        });
        // Release the boundary immediately: ownership commits while the
        // attempt cancellation is still fresh. The hook interactions run
        // on the blocking pool so no tokio worker thread is ever blocked.
        let boundary = {
            let hook = hook.clone();
            tokio::task::spawn_blocking(move || {
                hook.wait_entered();
                hook.proceed();
            })
        };
        boundary.await.expect("commit boundary released");
        let outcome = commit_task.await.expect("commit task returns an outcome");
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
            panic!("expected accepted");
        };
        // Attempt cancellation after the commit cannot reclaim the work.
        attempt_cancellation.cancel();
        await_test_started(&mut started, "the conversation-owned runner still starts").await;
        release.send_replace(true);
        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(
            terminal.state,
            BackgroundLifecycle::Succeeded,
            "the conversation-owned execution settles normally after the commit"
        );
    }

    /// M9c: the runtime drain wins before the background ownership boundary.
    /// The deterministic hook parks the real registry commit after its first
    /// lifecycle observation; drain then closes the shared lifecycle, so the
    /// second observation rolls the prepared dispatch back and never releases
    /// the runner's start gate.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn runtime_drain_wins_background_ownership_boundary() {
        let fixture = registry("conv_b8a79d0d-7164-7df2-87a6-81d0d1a98ab4");
        let lifecycle = crate::runtime::types::ConversationLifecycle::new();
        fixture.mailbox.bind_inactive(&lifecycle);
        assert!(lifecycle.activate(), "the runtime lifecycle is running");

        let (executor, started, _release) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let prepared = prepare(&fixture, &executor);
        let hook = Arc::new(CommitBoundaryHook::default());
        fixture.registry.install_commit_boundary_hook(hook.clone());

        let registry = fixture.registry.clone();
        let commit_task = tokio::task::spawn_blocking(move || {
            registry.commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
        });
        tokio::task::spawn_blocking({
            let hook = hook.clone();
            move || hook.wait_entered()
        })
        .await
        .expect("commit boundary waiter");

        assert!(lifecycle.begin_drain(), "drain wins the boundary race");
        hook.proceed();
        let result = commit_task
            .await
            .expect("commit task")
            .expect_err("drain refuses the new ownership commit");
        assert_eq!(
            result,
            super::BackgroundDispatchError::ConversationInactive {
                conversation_id: ConversationId::new("conv_b8a79d0d-7164-7df2-87a6-81d0d1a98ab4"),
            }
        );
        lifecycle.wait_for_no_admissions().await;
        assert_eq!(
            fixture.registry.all_snapshots(),
            [] as [crate::tools::background::BackgroundExecutionSnapshot; 0]
        );
        assert!(
            !*started.borrow(),
            "the runner never crossed its start gate"
        );
        assert_eq!(
            lifecycle.state(),
            crate::runtime::types::ConversationLifecycleState::Draining
        );
    }

    /// M9c: the background ownership boundary wins before drain. The commit
    /// returns its durable ownership result first; drain then treats the
    /// record as conversation-owned, requests runtime cancellation, and
    /// waits for the existing registry terminal/publication state machine.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn background_ownership_boundary_wins_runtime_drain() {
        let fixture = registry("conv_7870f0d8-bc08-7838-abf3-638d0f5eef7d");
        let lifecycle = crate::runtime::types::ConversationLifecycle::new();
        fixture.mailbox.bind_inactive(&lifecycle);
        assert!(lifecycle.activate(), "the runtime lifecycle is running");

        let (executor, mut started, release) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let prepared = prepare(&fixture, &executor);
        let hook = Arc::new(CommitBoundaryHook::default());
        fixture.registry.install_commit_boundary_hook(hook.clone());

        let registry = fixture.registry.clone();
        let commit_task = tokio::task::spawn_blocking(move || {
            registry
                .commit_dispatch(
                    prepared,
                    &crate::runtime::cancellation::CancellationSignal::new(),
                )
                .expect("ownership commit")
        });
        let boundary = tokio::task::spawn_blocking({
            let hook = hook.clone();
            move || {
                hook.wait_entered();
                hook.proceed();
            }
        });
        boundary.await.expect("commit boundary waiter");
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } =
            commit_task.await.expect("commit task")
        else {
            panic!("ownership commit wins before drain");
        };

        assert!(
            lifecycle.begin_drain(),
            "drain follows the ownership commit"
        );
        await_test_started(&mut started, "owned background runner starts").await;
        let cancelling = fixture
            .registry
            .cancel_with_reason(&execution_id, CancellationReason::RuntimeShutdown)
            .expect("owned execution remains cancellable during drain");
        assert_eq!(cancelling.state, BackgroundLifecycle::Cancelling);
        // The executor ignores the drain's cancellation request and proves
        // success: cancellation intent cannot overwrite the executor-proven
        // outcome (Issue #202).
        release.send_replace(true);
        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(terminal.state, BackgroundLifecycle::Succeeded);
        lifecycle.wait_for_no_admissions().await;
        assert_eq!(
            fixture
                .mailbox
                .select_pending_batch()
                .expect("select")
                .expect("terminal inbound")
                .items()
                .len(),
            1,
            "terminal publication remains durably pending after drain closes adoption"
        );
    }

    /// Cancellation winner consistency: cancellation commits while the
    /// executor runs; the executor ignores cancellation and returns
    /// `Success`; the registry canonicalizes the stored terminal result to
    /// `Cancelled` with the retained reason, and exactly one terminal
    /// inbound publication exists.
    /// Outcome certainty (Issue #202): cancellation intent commits while the
    /// executor runs, but the executor ignores the request and proves
    /// physical success. Cancellation intent owns the request fact and its
    /// reason, not the physical outcome: the execution settles as
    /// `Succeeded` with `ToolExecutionStatus::Success` — never `Cancelled`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancellation_intent_preserves_an_executor_proven_success() {
        let fixture = registry("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
        let (executor, mut started, release) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let prepared = prepare(&fixture, &executor);
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("the commit returns an outcome");
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
            panic!("accepted");
        };
        await_test_started(&mut started, "runner started").await;
        // Cancellation intent commits in the registry while the executor is
        // running.
        let cancelling = fixture.registry.cancel(&execution_id).expect("cancel");
        assert_eq!(cancelling.state, BackgroundLifecycle::Cancelling);
        // The executor ignores cancellation and returns Success.
        release.send_replace(true);
        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(
            terminal.state,
            BackgroundLifecycle::Succeeded,
            "the executor owns the physical terminal outcome it proved"
        );
        assert_ne!(
            terminal.state,
            BackgroundLifecycle::Cancelled,
            "a cancellation request is not a confirmed cancellation"
        );
        assert_eq!(
            terminal.result.expect("terminal result").status,
            ToolExecutionStatus::Success,
            "the executor-proven success is preserved, not rewritten"
        );
        let batch = fixture
            .mailbox
            .select_pending_batch()
            .expect("select")
            .expect("one terminal batch");
        assert_eq!(
            batch.items().len(),
            1,
            "exactly one terminal inbound publication"
        );
        let _ = fixture
            .mailbox
            .adopt_pending_batch(&batch, None)
            .expect("adopt");
        assert!(
            fixture
                .mailbox
                .select_pending_batch()
                .expect("select")
                .is_none()
        );
    }

    /// Outcome certainty (Issue #202): cancellation intent commits while the
    /// executor runs, and the executor proves physical cancellation
    /// settlement. Only this case settles as `Cancelled`, and the registry
    /// canonicalizes the result with the retained registry cancellation
    /// reason and the `DuringExecution` phase, replacing the executor's
    /// provisional reason and phase.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancellation_intent_canonicalizes_an_executor_proven_cancellation() {
        let fixture = registry("conv_f5ee60f1-f778-779f-879d-92f282e152be");
        let proven = ToolExecutionResult {
            deliveries: Vec::new(),
            status: ToolExecutionStatus::Cancelled {
                reason: crate::runtime::types::CancellationReason::ParentCancelled,
                phase: crate::tools::types::ToolCancellationPhase::BeforeStart,
            },
            ..success()
        };
        let (executor, mut started, release) = IgnoreCancellationExecutor::new(proven);
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let prepared = prepare(&fixture, &executor);
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("the commit returns an outcome");
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
            panic!("accepted");
        };
        await_test_started(&mut started, "runner started").await;
        // Cancellation intent commits in the registry while the executor is
        // running.
        let cancelling = fixture.registry.cancel(&execution_id).expect("cancel");
        assert_eq!(cancelling.state, BackgroundLifecycle::Cancelling);
        // The executor proves physical cancellation settlement.
        release.send_replace(true);
        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(
            terminal.state,
            BackgroundLifecycle::Cancelled,
            "an executor-proven cancellation settles as Cancelled"
        );
        assert_eq!(
            terminal.result.expect("terminal result").status,
            ToolExecutionStatus::Cancelled {
                reason: BACKGROUND_CANCEL_REASON,
                phase: crate::tools::types::ToolCancellationPhase::DuringExecution,
            },
            "the registry owns the canonical cancellation reason and phase"
        );
        let batch = fixture
            .mailbox
            .select_pending_batch()
            .expect("select")
            .expect("one terminal batch");
        assert_eq!(
            batch.items().len(),
            1,
            "exactly one terminal inbound publication"
        );
        let _ = fixture
            .mailbox
            .adopt_pending_batch(&batch, None)
            .expect("adopt");
        assert!(
            fixture
                .mailbox
                .select_pending_batch()
                .expect("select")
                .is_none()
        );
    }

    /// Outcome certainty (Issue #202): an executor that returns
    /// `OutcomeUnknown` without a cancellation winner settles under the
    /// truthful terminal lifecycle `OutcomeUnknown` — never `Failed` — and
    /// the stored result keeps its unknown status.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn outcome_unknown_settles_as_outcome_unknown_not_failed() {
        let fixture = registry("conv_5977bd2b-f716-7747-bbdc-9e0d573554de");
        let unknown = ToolExecutionResult {
            deliveries: Vec::new(),
            status: ToolExecutionStatus::OutcomeUnknown {
                detail: "remote termination could not be confirmed".to_owned(),
            },
            ..success()
        };
        let (executor, mut started, release) = IgnoreCancellationExecutor::new(unknown);
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let prepared = prepare(&fixture, &executor);
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("the commit returns an outcome");
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
            panic!("accepted");
        };
        await_test_started(&mut started, "runner started").await;
        release.send_replace(true);
        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(
            terminal.state,
            BackgroundLifecycle::OutcomeUnknown,
            "an unproven external outcome is a first-class terminal state"
        );
        assert_ne!(
            terminal.state,
            BackgroundLifecycle::Failed,
            "an unknown outcome is never labelled failed"
        );
        assert!(matches!(
            terminal.result.expect("terminal result").status,
            ToolExecutionStatus::OutcomeUnknown { .. }
        ));
    }

    /// Outcome certainty (Issue #202): a proven deadline settlement settles
    /// under `TimedOut`, not under the generic `Failed`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn timed_out_settles_as_timed_out_not_failed() {
        let fixture = registry("conv_b4656cbc-4ef4-7109-81cb-beddfc802ac8");
        let timed_out = ToolExecutionResult {
            deliveries: Vec::new(),
            status: ToolExecutionStatus::TimedOut,
            ..success()
        };
        let (executor, mut started, release) = IgnoreCancellationExecutor::new(timed_out);
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let prepared = prepare(&fixture, &executor);
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("the commit returns an outcome");
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
            panic!("accepted");
        };
        await_test_started(&mut started, "runner started").await;
        release.send_replace(true);
        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(terminal.state, BackgroundLifecycle::TimedOut);
        assert!(matches!(
            terminal.result.expect("terminal result").status,
            ToolExecutionStatus::TimedOut
        ));
    }

    /// Cancellation winner + unconfirmed external cancellation (Issue #202):
    /// cancellation intent commits while the executor runs, and the executor
    /// then reports `OutcomeUnknown` because remote termination could not be
    /// confirmed. The unknown outcome survives the cancellation winner: the
    /// lifecycle is neither rewritten to `Cancelled` (a cancellation request
    /// is not a confirmed cancellation) nor collapsed into `Failed`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancellation_winner_preserves_an_unconfirmed_outcome_unknown() {
        let fixture = registry("conv_80ff6e84-42c6-7500-b9aa-34057d02f303");
        let unknown = ToolExecutionResult {
            deliveries: Vec::new(),
            status: ToolExecutionStatus::OutcomeUnknown {
                detail: "cancellation was requested after dispatch, but remote termination could not be confirmed"
                    .to_owned(),
            },
            ..success()
        };
        let (executor, mut started, release) = IgnoreCancellationExecutor::new(unknown);
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let prepared = prepare(&fixture, &executor);
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("the commit returns an outcome");
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
            panic!("accepted");
        };
        await_test_started(&mut started, "runner started").await;
        // Cancellation intent wins in the registry while the executor runs.
        let cancelling = fixture.registry.cancel(&execution_id).expect("cancel");
        assert_eq!(cancelling.state, BackgroundLifecycle::Cancelling);
        // The executor cannot prove the remote termination.
        release.send_replace(true);
        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(
            terminal.state,
            BackgroundLifecycle::OutcomeUnknown,
            "an unproven cancellation survives as the honest unknown"
        );
        assert_ne!(
            terminal.state,
            BackgroundLifecycle::Cancelled,
            "a cancellation request is not a confirmed cancellation"
        );
        assert_ne!(
            terminal.state,
            BackgroundLifecycle::Failed,
            "an unknown outcome is never labelled failed"
        );
        assert!(matches!(
            terminal.result.expect("terminal result").status,
            ToolExecutionStatus::OutcomeUnknown { .. }
        ));
    }

    /// A test observer collecting every published snapshot in order, so a
    /// regression can prove the exact transition sequence (including the
    /// intermediate non-terminal publication-pending state).
    #[derive(Default)]
    struct CollectingObserver {
        snapshots: std::sync::Mutex<Vec<super::BackgroundExecutionSnapshot>>,
    }

    impl super::BackgroundObserver for CollectingObserver {
        fn on_snapshot(
            &self,
            snapshot: &super::BackgroundExecutionSnapshot,
            _cut: crate::runtime::identity::ObservationCollectionCut,
            _ordinal: Option<u64>,
        ) {
            self.snapshots
                .lock()
                .expect("observer lock")
                .push(snapshot.clone());
        }
    }

    /// A test durability-failure sink recording every exhausted-budget
    /// report, so a regression can await the production degradation signal
    /// deterministically.
    #[derive(Default)]
    struct RecordingFailureSink {
        calls: std::sync::Mutex<Vec<(ToolExecutionId, String)>>,
        notify: tokio::sync::Notify,
    }

    impl super::BackgroundDurabilityFailureSink for RecordingFailureSink {
        fn terminal_publication_failed(&self, execution_id: &ToolExecutionId, diagnostic: String) {
            self.calls
                .lock()
                .expect("sink lock")
                .push((execution_id.clone(), diagnostic));
            self.notify.notify_one();
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn job_observation_reattaches_to_one_published_result_after_registry_loss() {
        use crate::agent::cancellation::AgentCancellation;
        use crate::durable::wait::NativeWaitStore;
        use crate::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
        use crate::runtime::identity::{AgentId, AttemptId, MessageId};
        use crate::runtime::wait::NativeWait;
        let plane = file_registry("conv_9322b284-dad8-7d4c-bca9-737a4585658c");
        let jobs = &plane.registry;
        let agent = AgentId::new("root");
        jobs.bind_job_owner(agent.clone(), Vec::new).unwrap();
        let mut result = success();
        result.content.push(ToolResultContent::Json {
            value: serde_json::json!({"output":"one result"}),
        });
        let (executor, mut started, release) = IgnoreCancellationExecutor::new(result);
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let environment = ToolEnvironment::new();
        let prepared = jobs
            .prepare_dispatch(
                &background_invocation("bash"),
                &executor,
                environment.clone(),
            )
            .unwrap();
        let BackgroundDispatchOutcome::Accepted {
            execution_id,
            job_id,
            ..
        } = jobs
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .unwrap()
        else {
            panic!("Job admission")
        };
        await_test_started(&mut started, "Job started").await;
        let mut call = background_invocation("job_output");
        call.mode = ToolInvocationMode::Foreground;
        call.arguments = serde_json::json!({"job_id":job_id,"wait":true});
        let wait = NativeWait::direct(
            plane.store.clone(),
            AttemptId::new("job-observer"),
            call.id.clone(),
            &ToolCallOccurrenceRef::new(MessageId::new("job-parent"), ContentBlockIndex::new(0)),
        );
        let cancel = AgentCancellation::new(CancellationReason::UserRequested);
        {
            let mut operation = Box::pin(wait.clone().scope(jobs.execute_child_job_tool(
                call.clone(),
                None,
                &environment,
                cancel.execution_cancellation(),
            )));
            assert!(futures_util::poll!(&mut operation).is_pending());
        }
        let original = plane.store.observation_wait(&wait.owner).unwrap().unwrap();
        assert!(original.result.is_none());
        assert_eq!(
            jobs.job_list().unwrap().jobs[0].status,
            super::JobStatus::Running
        );
        release.send_replace(true);
        jobs.wait_until_terminal(&execution_id).await.unwrap();
        let published = jobs.job_output(job_id, None).await.unwrap();
        assert_eq!(published.output, "one result");
        let mut resources = jobs.resources.clone();
        let reopened = Arc::new(
            crate::durable::SqliteConversationStore::open(
                jobs.conversation_id.clone(),
                plane.store_path(),
            )
            .unwrap(),
        );
        resources.mailbox = ConversationInboundMailbox::over_store(reopened);
        let restored = ConversationBackgroundRegistry::new(jobs.conversation_id.clone(), resources);
        restored.bind_job_owner(agent, Vec::new).unwrap();
        let (result, _) = wait
            .clone()
            .scope(restored.execute_child_job_tool(
                call,
                None,
                &environment,
                cancel.execution_cancellation(),
            ))
            .await;
        let mut projected = published.clone();
        projected.job.owner_agent_id = super::AgentId::new("/root");
        assert_eq!(
            result.content,
            vec![ToolResultContent::Json {
                value: serde_json::json!(projected)
            }]
        );
        let settled = plane.store.observation_wait(&wait.owner).unwrap().unwrap();
        assert_eq!(settled.deadline, original.deadline);
        assert_eq!(settled.result.as_deref(), Some(&result));
        assert_eq!(restored.job_output(job_id, None).await.unwrap(), published);
        let stopped = restored.job_kill(job_id, None).await.unwrap();
        assert_eq!(stopped.job, published.job);
        assert_eq!(stopped.outcome, super::JobKillOutcome::AlreadyFinished);
        assert_eq!(plane.store.load_pending().unwrap().len(), 1);
        assert_recovered_supervision(&plane, &published).await;
    }

    async fn assert_recovered_supervision(plane: &FileRegistry, published: &super::JobOutput) {
        use crate::runtime::identity::AgentId;
        let supervisor = ConversationId::generate();
        let sibling = ConversationId::generate();
        let reopen = |id: ConversationId| {
            let store =
                crate::durable::SqliteConversationStore::open(id.clone(), plane.store_path())
                    .unwrap();
            let mut resources = plane.registry.resources.clone();
            resources.mailbox = ConversationInboundMailbox::over_store(Arc::new(store));
            let registry = ConversationBackgroundRegistry::new(id, resources);
            registry
                .bind_job_owner(AgentId::new("supervisor"), Vec::new)
                .unwrap();
            registry
        };
        // Reproduce the directory edge written by the child's admission.
        drop(reopen(supervisor.clone()));
        let database = rusqlite::Connection::open(plane.store_path()).unwrap();
        assert_eq!(database.execute(
            "UPDATE conversations SET owner_conversation_id=(SELECT id FROM conversations WHERE key=?1),
             record=json_set(record,'$.owner_agent',?2) WHERE key=?3",
            rusqlite::params![supervisor.as_str(),published.job.owner_agent_id.as_str(),plane.registry.conversation_id.as_str()],
        ).unwrap(),1);
        drop(database);
        let root = reopen(supervisor);
        root.bind_child_names(|_| Some("explore_1".into()));
        let id = published.job.id;
        let mut output = root.job_output(id, None).await.unwrap();
        assert_eq!(&output, published);
        assert_eq!(
            root.job_kill(id, None).await.unwrap().outcome,
            super::JobKillOutcome::AlreadyFinished
        );
        root.project_job_owners(std::slice::from_mut(&mut output.job))
            .unwrap();
        assert_eq!(output.job.owner_agent_id.as_str(), "explore_1");
        let other = reopen(sibling);
        assert!(matches!(
            other.job_output(id, None).await,
            Err(super::JobControlError::UnknownJob)
        ));
        assert!(matches!(
            other.job_kill(id, None).await,
            Err(super::JobControlError::UnknownJob)
        ));
    }

    /// Issue #63 (Blocker 2, Tests 1+2): when the real runner's first
    /// durable terminal-inbound publication fails, the **production**
    /// settlement continuation — never a test-only manual retry — performs
    /// the bounded registry-owned retry: the record passes through the
    /// explicit `PublishingTerminal` state and reaches its terminal state
    /// exactly once, with exactly one durable terminal inbound under the
    /// stable deterministic correlation.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::too_many_lines)] // One settlement path, asserted end to end.
    async fn first_publication_failure_is_retried_by_the_production_runner() {
        let fixture = file_registry("conv_9322b284-dad8-7d4c-bca9-737a4585658c");
        let observer = Arc::new(CollectingObserver::default());
        fixture
            .registry
            .install_observer_and_snapshots(observer.clone());
        let (executor, mut started, release) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let prepared = fixture
            .registry
            .prepare_dispatch(
                &background_invocation("bash"),
                &executor,
                ToolEnvironment::new(),
            )
            .expect("prepare");
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("commit");
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
            panic!("accepted");
        };
        await_test_started(&mut started, "runner started").await;

        // Arm exactly one acceptance fault, then release the real runner:
        // publication attempt #1 fails durably, and the runner's own
        // bounded retry (attempt #2) must finalize the settlement.
        fixture.store.arm_fail_accept_times(1);
        release.send_replace(true);

        // The production path itself advances the record to terminal; no
        // test code drives the retry.
        let terminal = tokio::time::timeout(
            TEST_LIVENESS_GUARD,
            fixture.registry.wait_until_terminal(&execution_id),
        )
        .await
        .expect("terminal wait exceeded liveness guard")
        .expect("execution record");
        assert_eq!(terminal.state, BackgroundLifecycle::Succeeded);
        assert!(terminal.result.is_some(), "the terminal result is stored");

        // The transition sequence proves attempt #1 failed into the
        // explicit publication-pending state and the production retry
        // committed the terminal lifecycle.
        let states: Vec<BackgroundLifecycle> = observer
            .snapshots
            .lock()
            .expect("observer lock")
            .iter()
            .map(|snapshot| snapshot.state)
            .collect();
        let publishing = states
            .iter()
            .filter(|state| **state == BackgroundLifecycle::PublishingTerminal)
            .count();
        assert_eq!(
            publishing, 1,
            "exactly one failed publication attempt entered PublishingTerminal: {states:?}"
        );
        let succeeded = states
            .iter()
            .filter(|state| **state == BackgroundLifecycle::Succeeded)
            .count();
        assert_eq!(succeeded, 1, "terminal exactly once: {states:?}");
        let publishing_at = states
            .iter()
            .position(|state| *state == BackgroundLifecycle::PublishingTerminal)
            .expect("the publication-pending state was observed");
        let succeeded_at = states
            .iter()
            .position(|state| *state == BackgroundLifecycle::Succeeded)
            .expect("the terminal state was observed");
        assert!(
            publishing_at < succeeded_at,
            "the retry commits the terminal lifecycle after the failed attempt: {states:?}"
        );

        // Durable terminal inbound exactly once, under the stable
        // correlation: the retry resolved the same acceptance.
        let items = fixture.store.load_pending().expect("load");
        assert_eq!(items.len(), 1, "exactly one durable terminal inbound");
        let expected_correlation = format!("background-terminal:{}", execution_id.as_str());
        assert_eq!(
            items[0].correlation.as_deref(),
            Some(expected_correlation.as_str()),
            "the bounded retry used the same deterministic correlation"
        );
        let events = fixture.store.read_events(None, 10).expect("events").events;
        // The durable background lifecycle is exactly two facts: the
        // ownership commit that preceded the external side effect (Issue #12,
        // M9a) and the one terminal publication that closes it.
        assert!(
            matches!(
                &events[0].event,
                RuntimeEvent::BackgroundExecutionCommitted {
                    execution_id: event_execution,
                    ..
                } if event_execution == &execution_id
            ),
            "the ownership commit precedes the execution: {:?}",
            events[0].event
        );
        let published: Vec<&RuntimeEvent> = events
            .iter()
            .map(|envelope| &envelope.event)
            .filter(|event| matches!(event, RuntimeEvent::BackgroundTerminalPublished { .. }))
            .collect();
        assert_eq!(
            published.len(),
            1,
            "terminal publication fact is exactly once"
        );
        assert!(matches!(
            published[0],
            RuntimeEvent::BackgroundTerminalPublished {
                execution_id: event_execution,
                message_id,
                ..
            } if event_execution == &execution_id && message_id == &items[0].message_id
        ));
    }

    /// Issue #63 (Blocker 2, Test 3): when the bounded publication budget
    /// (attempt #1 in `finish` plus the one registry-owned retry) is
    /// exhausted, the terminal candidate remains retained in the explicit
    /// non-terminal `PublishingTerminal` state, no false terminal
    /// publication exists, and the registry reports the failure through the
    /// narrow durability-failure seam exactly once — no hot loop and no
    /// further publication attempts.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exhausted_publication_budget_retains_candidate_and_reports_failure() {
        let fixture = file_registry("conv_db8fb642-5db8-7a94-ba32-ec583e6b458a");
        let observer = Arc::new(CollectingObserver::default());
        fixture
            .registry
            .install_observer_and_snapshots(observer.clone());
        let sink = Arc::new(RecordingFailureSink::default());
        fixture
            .registry
            .install_failure_sink(sink.clone() as Arc<dyn super::BackgroundDurabilityFailureSink>);
        let (executor, mut started, release) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let prepared = fixture
            .registry
            .prepare_dispatch(
                &background_invocation("bash"),
                &executor,
                ToolEnvironment::new(),
            )
            .expect("prepare");
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("commit");
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
            panic!("accepted");
        };
        await_test_started(&mut started, "runner started").await;

        // Arm exactly two acceptance faults: the full bounded publication
        // budget of the production settlement continuation.
        fixture.store.arm_fail_accept_times(2);
        release.send_replace(true);

        // The runner reports the exhausted budget through the failure seam
        // after attempt #2 — deterministically, no polling.
        tokio::time::timeout(TEST_LIVENESS_GUARD, sink.notify.notified())
            .await
            .expect("the exhausted budget report exceeded the liveness guard");

        // The candidate remains retained in the explicit non-terminal
        // state; no false terminal publication exists.
        let snapshot = fixture.registry.snapshot(&execution_id).expect("record");
        assert_eq!(snapshot.state, BackgroundLifecycle::PublishingTerminal);
        assert_ne!(
            snapshot.state,
            BackgroundLifecycle::Running,
            "the record must not fake Running after the executor has returned"
        );
        assert!(
            snapshot.result.is_none(),
            "a candidate is private until publication"
        );
        let state = fixture.registry.state();
        let retained = state.records[state.index[&execution_id]]
            .pending_terminal
            .as_ref()
            .unwrap();
        assert_eq!(retained.result.status, ToolExecutionStatus::Success);
        drop(state);
        assert!(
            fixture.store.load_pending().expect("load").is_empty(),
            "no durable pending record committed"
        );
        assert!(
            fixture.store.load_canonical().expect("load").is_empty(),
            "no durable canonical record committed"
        );

        // Bounded: exactly two publication attempts (two `PublishingTerminal`
        // transitions) and exactly one exhaustion report — the sink fires
        // after the last attempt, so no further attempt can still be in
        // flight; there is no hot loop.
        let states: Vec<BackgroundLifecycle> = observer
            .snapshots
            .lock()
            .expect("observer lock")
            .iter()
            .map(|snapshot| snapshot.state)
            .collect();
        let publishing = states
            .iter()
            .filter(|state| **state == BackgroundLifecycle::PublishingTerminal)
            .count();
        assert_eq!(
            publishing, 2,
            "exactly the bounded budget of two publication attempts ran: {states:?}"
        );
        assert!(
            !states.iter().any(|state| state.is_terminal()),
            "no false terminal publication: {states:?}"
        );
        let calls = sink.calls.lock().expect("sink lock").len();
        assert_eq!(calls, 1, "the exhaustion was reported exactly once");
    }

    /// Issue #63 (Finding 3): successful terminal settlement implies the
    /// terminal inbound already obtained durable ownership, and that durable
    /// delivery survives a reopen (process restart).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn successful_terminal_settlement_implies_durable_inbound_ownership() {
        let fixture = file_registry("conv_9332f327-f50a-7424-8d79-03312b58bac0");
        let (executor, mut started, release) = IgnoreCancellationExecutor::new(success());
        let executor: Arc<dyn ToolExecutor> = Arc::new(executor);
        let prepared = fixture
            .registry
            .prepare_dispatch(
                &background_invocation("bash"),
                &executor,
                ToolEnvironment::new(),
            )
            .expect("prepare");
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("commit");
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
            panic!("accepted");
        };
        await_test_started(&mut started, "runner started").await;
        release.send_replace(true);
        let terminal = fixture
            .registry
            .wait_until_terminal(&execution_id)
            .await
            .expect("terminal");
        assert_eq!(terminal.state, BackgroundLifecycle::Succeeded);
        // The durable terminal inbound is owned before the terminal registry
        // state: it is durably pending, awaiting safe-boundary adoption.
        assert_eq!(
            fixture.store.load_pending().expect("load").len(),
            1,
            "exactly one durable terminal delivery"
        );
        // A second connection over the same database file (the process
        // restart boundary) observes the same durable delivery.
        let reopened = crate::durable::SqliteConversationStore::open(
            ConversationId::new("conv_9332f327-f50a-7424-8d79-03312b58bac0"),
            fixture.store_path(),
        )
        .expect("reopen");
        assert_eq!(
            reopened.load_pending().expect("load").len(),
            1,
            "the durable terminal delivery survives restart"
        );
    }

    /// Oversized multibyte progress cannot panic or strand the execution:
    /// the shared UTF-8-safe bound normalizes the message and the execution
    /// still reaches its terminal state.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn oversized_multibyte_progress_cannot_panic_or_strand() {
        struct ProgressThenDone;
        impl ToolExecutor for ProgressThenDone {
            fn start<'a>(
                &'a self,
                _invocation: ToolInvocation,
                context: ToolExecutionContext<'a>,
            ) -> crate::tools::executor::ToolExecutionHandle<'a> {
                let message = format!("{}😀", "x".repeat(1024));
                context.progress.report(ToolProgress {
                    message: Some(message),
                    completed: Some(1.0),
                    total: Some(2.0),
                });
                crate::tools::executor::ToolExecutionHandle::settled_by_operation(
                    Box::pin(async move { success() }),
                    context.cancellation.clone(),
                )
            }

            fn progress_capability(&self) -> ToolProgressCapability {
                ToolProgressCapability::None
            }
        }
        let sink = Arc::new(RecordingEventSink::new());
        let sink_dyn: Arc<dyn crate::events::RuntimeEventSink> = sink.clone();
        let dir = tempfile::tempdir().expect("temp dir");
        let workspace_root = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace_root).expect("workspace");
        let artifacts = dir.path().join("artifacts");
        let conversation = ConversationId::new("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
        let mailbox = ConversationInboundMailbox::new(conversation.clone());
        let registry = ConversationBackgroundRegistry::new(
            conversation.clone(),
            BackgroundResources {
                mailbox: mailbox.clone(),
                workspace: Workspace::new(&workspace_root).expect("workspace"),
                artifacts: ArtifactStore::new(conversation.clone(), &artifacts).expect("artifacts"),
                tool_output: crate::tools::managed_output::ManagedToolOutput::new(
                    conversation,
                    artifacts.join("tool-output"),
                )
                .expect("managed tool output"),
                clock: Arc::new(crate::runtime::SystemClock),
                event_sink: Some(sink_dyn),
            },
        );
        let fixture = TestRegistry {
            registry,
            mailbox,
            _dir: dir,
        };
        let executor: Arc<dyn ToolExecutor> = Arc::new(ProgressThenDone);
        let prepared = fixture
            .registry
            .prepare_dispatch(
                &background_invocation("bash"),
                &executor,
                ToolEnvironment::new(),
            )
            .expect("prepare");
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("the commit returns an outcome");
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
            panic!("accepted");
        };
        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(
            terminal.state,
            BackgroundLifecycle::Succeeded,
            "the oversized progress must not strand the execution"
        );
        let progress = terminal.progress.expect("progress snapshot");
        let message = progress.message.expect("message");
        assert!(
            message.len() <= crate::tools::limits::MAX_PROGRESS_MESSAGE_BYTES,
            "the snapshot message is bounded"
        );
        assert_eq!(progress.completed, Some(1.0));
        assert_eq!(progress.total, Some(2.0));
        let progress_events = sink
            .as_ref()
            .events()
            .into_iter()
            .filter(|event| {
                matches!(
                    event,
                    crate::events::RuntimeEvent::ToolExecutionProgress { .. }
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(progress_events.len(), 1);
    }

    const TEST_LIVENESS_GUARD: std::time::Duration = std::time::Duration::from_mins(2);

    async fn await_test_started(started: &mut watch::Receiver<bool>, description: &'static str) {
        tokio::time::timeout(
            TEST_LIVENESS_GUARD,
            started.wait_for(|is_started| *is_started),
        )
        .await
        .unwrap_or_else(|_| panic!("{description}: start wait exceeded liveness guard"))
        .expect("start channel stays open");
    }

    async fn wait_for_terminal(
        fixture: &TestRegistry,
        execution_id: &ToolExecutionId,
    ) -> super::BackgroundExecutionSnapshot {
        tokio::time::timeout(
            TEST_LIVENESS_GUARD,
            fixture.registry.wait_until_terminal(execution_id),
        )
        .await
        .expect("terminal wait exceeded liveness guard")
        .expect("execution record")
    }

    /// The unused-reason guard: `BACKGROUND_CANCEL_REASON` is the
    /// conversation-owned cancellation reason.
    #[test]
    fn background_cancel_reason_is_user_requested() {
        assert_eq!(BACKGROUND_CANCEL_REASON, CancellationReason::UserRequested);
    }

    // -------------------------------------------------------------------
    // Issue #86: the background live-output channel
    // -------------------------------------------------------------------

    /// A no-op progress reporter for direct native-tool invocations.
    struct NoopProgress;

    impl crate::tools::executor::ProgressReporter for NoopProgress {
        fn report(&self, _progress: ToolProgress) {}
    }

    /// Background ownership captures the attempt's effective
    /// `ToolEnvironment` at prepare time. The detached runner keeps exactly
    /// that value even after the conversation's current capability state
    /// moves on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn background_execution_keeps_the_attempt_tool_environment() {
        let fixture = registry("conv_1aa45b76-00b5-7ed6-8bfb-0d97f8d64d36");
        let admitted = ToolEnvironment::from_authorized(vec![(
            "RUSTX_ADMITTED".to_owned(),
            "attempt-a".to_owned(),
        )])
        .expect("authorized environment");
        let observed = Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let executor: Arc<dyn ToolExecutor> =
            Arc::new(EnvironmentRecordingExecutor(observed.clone()));
        let invocation = ToolInvocation {
            id: crate::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("background-environment"),
            },
            tool_id: ToolId::new("tool-read"),
            tool_name: "read".to_owned(),
            mode: ToolInvocationMode::Background,
            arguments: serde_json::json!({}),
        };
        let prepared = fixture
            .registry
            .prepare_dispatch(&invocation, &executor, admitted.clone())
            .expect("prepare background execution");
        let outcome = fixture
            .registry
            .commit_dispatch(prepared, &crate::runtime::CancellationSignal::new())
            .expect("commit background execution");
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
            panic!("background execution must be accepted");
        };
        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(terminal.state, BackgroundLifecycle::Succeeded);
        assert_eq!(
            observed.lock().expect("observed environment").as_slice(),
            admitted.authorized_entries()
        );
    }

    /// An executor that records the authorized environment it observed.
    struct EnvironmentRecordingExecutor(Arc<std::sync::Mutex<Vec<(String, String)>>>);

    impl ToolExecutor for EnvironmentRecordingExecutor {
        fn start<'a>(
            &'a self,
            _invocation: ToolInvocation,
            context: ToolExecutionContext<'a>,
        ) -> crate::tools::executor::ToolExecutionHandle<'a> {
            *self.0.lock().expect("record environment") =
                context.environment.authorized_entries().to_vec();
            crate::tools::executor::ToolExecutionHandle::settled_by_operation(
                Box::pin(async move { success() }),
                context.cancellation.clone(),
            )
        }

        fn progress_capability(&self) -> ToolProgressCapability {
            ToolProgressCapability::None
        }
    }

    /// An executor that returns its fixed result immediately.
    struct InstantExecutor(ToolExecutionResult);

    impl ToolExecutor for InstantExecutor {
        fn start<'a>(
            &'a self,
            _invocation: ToolInvocation,
            context: ToolExecutionContext<'a>,
        ) -> crate::tools::executor::ToolExecutionHandle<'a> {
            let result = self.0.clone();
            crate::tools::executor::ToolExecutionHandle::settled_by_operation(
                Box::pin(async move { result }),
                context.cancellation.clone(),
            )
        }

        fn progress_capability(&self) -> ToolProgressCapability {
            ToolProgressCapability::None
        }
    }

    /// The live-output file is allocated at prepare time — strictly before
    /// the ownership commit — and a rollback discards it: no accepted
    /// execution ever advertises a nonexistent path, and no failed
    /// pre-commit dispatch leaves an orphan file behind.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_live_output_file_exists_from_prepare_and_rolls_back_cleanly() {
        let fixture = registry("conv_fbd950ff-9626-79cc-af4c-2c99c9542f16");
        let executor: Arc<dyn ToolExecutor> = Arc::new(InstantExecutor(success()));
        assert_eq!(
            fixture.registry.all_snapshots(),
            [] as [crate::tools::background::BackgroundExecutionSnapshot; 0]
        );
        let prepared = prepare(&fixture, &executor);
        let first_id = prepared.execution_id.clone();
        let output_path = fixture
            .registry
            .resources()
            .tool_output
            .background_output_path(&first_id);
        assert!(
            output_path.exists() && std::fs::read(&output_path).expect("read").is_empty(),
            "the live-output file exists, empty, from the prepare stage on"
        );
        // Rollback (drop without commit): the allocated file is discarded.
        drop(prepared);
        assert!(
            !output_path.exists(),
            "a rolled-back dispatch leaves no orphan output file"
        );

        // A fresh prepare gets the next identity (the sequence never
        // reuses a prepared id) and allocates its own live-output file.
        let prepared = prepare(&fixture, &executor);
        assert_ne!(prepared.execution_id, first_id);
        let second_id = prepared.execution_id.clone();
        let output_path = fixture
            .registry
            .resources()
            .tool_output
            .background_output_path(&prepared.execution_id);
        assert!(output_path.exists(), "re-allocation after rollback");
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("commit");
        let BackgroundDispatchOutcome::Accepted {
            execution_id,
            job_id: _,
            result,
        } = outcome
        else {
            panic!("accepted");
        };
        assert_eq!(execution_id, second_id);
        let accepted = match &result.content[0] {
            crate::tools::types::ToolResultContent::Json { value } => value.clone(),
            other => panic!("expected JSON, got {other:?}"),
        };
        let advertised = accepted["full_output_path"].as_str().expect("output_path");
        assert_eq!(advertised, output_path.to_str().expect("utf8 path"));
        assert!(std::path::Path::new(advertised).is_absolute());
        assert!(
            advertised.ends_with(".output")
                && std::path::Path::new(&advertised)
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with("e-"),
            "the live-output locator shape: {advertised}"
        );
        assert!(
            accepted["note"]
                .as_str()
                .expect("note")
                .contains("job_output"),
            "the accepted result carries Job output guidance"
        );
        // A non-streaming executor produces no output; the file exists and
        // stays empty, and the execution still settles normally.
        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(terminal.state, BackgroundLifecycle::Succeeded);
        assert_eq!(std::fs::read(&output_path).expect("read"), b"");
    }

    /// An output-allocation failure refuses the dispatch before any commit:
    /// no record, no runner, no orphan file, and no consumed execution
    /// identity.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_output_allocation_failure_refuses_the_dispatch_pre_commit() {
        let fixture = registry("conv_c7242776-e0dc-71a7-b909-e30a9f2a5a99");
        fixture
            .registry
            .resources()
            .tool_output
            .set_force_open_failures(true);
        let executor: Arc<dyn ToolExecutor> = Arc::new(InstantExecutor(success()));
        let error = fixture
            .registry
            .prepare_dispatch(
                &background_invocation("bash"),
                &executor,
                ToolEnvironment::new(),
            )
            .expect_err("the allocation failure refuses the dispatch");
        assert!(
            matches!(error, super::BackgroundDispatchError::Output { .. }),
            "typed output-allocation refusal: {error}"
        );
        assert_eq!(
            std::fs::read_dir(fixture.registry.resources().tool_output.root().unwrap())
                .unwrap()
                .filter(|e| e
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("e-"))
                .count(),
            0
        );
        assert!(
            fixture.registry.all_snapshots().is_empty(),
            "no execution record exists"
        );
        // A refused preparation creates no accepted work. A subsequent allocation
        // obtains its own durable identity after the storage failure is lifted.
        fixture
            .registry
            .resources()
            .tool_output
            .set_force_open_failures(false);
        let prepared = prepare(&fixture, &executor);
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("commit");
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
            panic!("accepted");
        };
        assert_eq!(
            uuid::Uuid::parse_str(execution_id.as_str().strip_prefix("exec_").unwrap())
                .unwrap()
                .get_version_num(),
            7
        );
        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(terminal.state, BackgroundLifecycle::Succeeded);
    }

    #[cfg(unix)]
    #[derive(Clone, Copy)]
    enum BashCancellationWindow {
        ExecutorConstruction,
        OperationPoll,
        ClientStart,
    }

    #[cfg(unix)]
    #[allow(clippy::too_many_lines)] // The acceptance, cancellation and Read all share the same identity.
    async fn cancel_accepted_bash(window: BashCancellationWindow) {
        use crate::tools::types::ManagedOutputContinuation;
        use rustx_execution_protocol::process::{
            OperationState, ProcessReply, ProcessRequest, SettledDisposition,
        };

        let mut fixture = file_registry("conv_a4f701da-4b9e-7f7d-a716-960562cb59f0");
        fixture
            .registry
            .bind_job_owner(
                crate::runtime::identity::AgentId::new("job-owner"),
                Vec::new,
            )
            .unwrap();
        let workspace = fixture.registry.resources().workspace.root().to_path_buf();
        let execution =
            crate::session_execution_support::ExecutionFixture::with_mount_view(&workspace, None);
        fixture
            .registry
            .resources
            .workspace
            .bind_execution_scope(Some(execution.scope.clone()));
        let signal = crate::runtime::CancellationSignal::new();
        let cancellation = crate::runtime::ExecutionCancellation::detached(
            signal.clone(),
            CancellationReason::UserRequested,
        );
        let invocation = ToolInvocation {
            id: crate::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("cancel-after-accept"),
            },
            tool_id: ToolId::new("tool-bash"),
            tool_name: "bash".into(),
            mode: ToolInvocationMode::Background,
            arguments: serde_json::json!({"command": "printf start >> started"}),
        };
        let early_gate = Arc::new(FirstPollGate::default());
        let (prepared, driver_hold) = if matches!(window, BashCancellationWindow::ClientStart) {
            let bash = crate::tools::native::PreparedBash::register(
                &invocation,
                &fixture.registry.resources.workspace,
                fixture.registry.conversation_id(),
                &ToolEnvironment::new(),
                &cancellation,
            )
            .await
            .unwrap();
            let hold = bash.hold_before_start();
            let prepared = fixture
                .registry
                .prepare_runner(
                    &invocation,
                    BackgroundExecutor::Bash(Arc::new(bash)),
                    ToolEnvironment::new(),
                    crate::tools::mcp::McpRuntimeLeaseSet::default(),
                    false,
                )
                .unwrap();
            (prepared, Some(hold))
        } else {
            match window {
                BashCancellationWindow::ExecutorConstruction => {
                    fixture.registry.install_first_poll_hook(early_gate.clone());
                }
                BashCancellationWindow::OperationPoll => {
                    fixture.registry.state().operation_poll_hook = Some(early_gate.clone());
                }
                BashCancellationWindow::ClientStart => unreachable!(),
            }
            let prepared = fixture
                .registry
                .prepare_native_bash(&invocation, ToolEnvironment::new(), &cancellation)
                .await
                .unwrap();
            (prepared, None)
        };
        let BackgroundDispatchOutcome::Accepted {
            execution_id,
            job_id,
            result,
        } = fixture
            .registry
            .commit_dispatch_owned(prepared, &signal)
            .await
            .unwrap()
        else {
            panic!("the Job must first expose the Client locator");
        };
        let crate::tools::types::ToolResultContent::Json { value } = &result.content[0] else {
            panic!("accepted job envelope")
        };
        let path = std::path::PathBuf::from(value["full_output_path"].as_str().unwrap());
        let release_driver = if let Some((entered, parked)) = driver_hold {
            tokio::time::timeout(TEST_LIVENESS_GUARD, entered)
                .await
                .unwrap()
                .unwrap();
            Some(parked)
        } else {
            tokio::time::timeout(TEST_LIVENESS_GUARD, early_gate.wait_entered())
                .await
                .unwrap();
            None
        };
        let output = crate::tools::native::bash_operation_at(&path).unwrap();
        let endpoint = execution.scope.endpoint().unwrap();
        let key = output.key_for(&endpoint).unwrap();
        let request = ProcessRequest::Query { key: key.clone() };
        let before_cancel = tokio::task::spawn_blocking({
            let endpoint = endpoint.clone();
            move || {
                endpoint.process_until(&request, std::time::Instant::now() + TEST_LIVENESS_GUARD)
            }
        })
        .await
        .unwrap()
        .unwrap();
        assert!(matches!(
            before_cancel,
            ProcessReply::State {
                state: OperationState::Registered,
                ..
            }
        ));
        let kill = fixture.registry.job_kill(job_id, Some("stop before start"));
        tokio::pin!(kill);
        assert!(futures_util::poll!(&mut kill).is_pending());
        if release_driver.is_none() {
            early_gate.resume();
        }
        let snapshot = tokio::time::timeout(TEST_LIVENESS_GUARD, async {
            loop {
                let endpoint = endpoint.clone();
                let request = ProcessRequest::Query { key: key.clone() };
                let reply = tokio::task::spawn_blocking(move || {
                    endpoint
                        .process_until(&request, std::time::Instant::now() + TEST_LIVENESS_GUARD)
                })
                .await
                .unwrap();
                match reply {
                    Ok(ProcessReply::State {
                        state: OperationState::Settled(snapshot),
                        ..
                    }) => break snapshot,
                    Ok(ProcessReply::State {
                        state: OperationState::Registered,
                        ..
                    }) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    other => panic!("unexpected pre-START state: {other:?}"),
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(snapshot.disposition, SettledDisposition::Cancelled);
        assert!(snapshot.physical_settlement_proven);
        assert_eq!(snapshot.final_sequence.get(), 0);
        if let Some(release) = release_driver {
            assert!(futures_util::poll!(&mut kill).is_pending());
            release.send(()).unwrap();
        }
        let receipt = tokio::time::timeout(TEST_LIVENESS_GUARD, kill)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(receipt.outcome, super::JobKillOutcome::Stopped);
        assert_eq!(receipt.job.status, super::JobStatus::Cancelled);
        let terminal = fixture.registry.snapshot(&execution_id).unwrap();
        assert_eq!(terminal.state, BackgroundLifecycle::Cancelled);
        let result = terminal.result.unwrap();
        assert_eq!(
            result.status,
            ToolExecutionStatus::Cancelled {
                reason: CancellationReason::UserRequested,
                phase: if matches!(window, BashCancellationWindow::ExecutorConstruction) {
                    crate::tools::types::ToolCancellationPhase::BeforeStart
                } else {
                    crate::tools::types::ToolCancellationPhase::DuringExecution
                },
            }
        );
        assert_eq!(
            result.managed_output.as_deref(),
            Some(&ManagedOutputContinuation::Complete {
                locator: path.clone()
            })
        );
        let capture = tokio::task::spawn_blocking(move || {
            endpoint.process_until(
                &ProcessRequest::BashCapture { key },
                std::time::Instant::now() + TEST_LIVENESS_GUARD,
            )
        })
        .await
        .unwrap()
        .unwrap();
        assert!(
            matches!(capture, ProcessReply::Unknown { .. }),
            "the Client file was reclaimed"
        );
        let events = fixture.store.read_events(None, 16).unwrap().events;
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    &event.event,
                    RuntimeEvent::BackgroundTerminalPublished { execution_id: owner, .. }
                        if owner.as_str() == execution_id.as_str()
                ))
                .count(),
            1,
        );
        let resources = fixture.registry.resources();
        let environment = ToolEnvironment::new();
        let read = crate::tools::native::ReadTool
            .start(
                ToolInvocation {
                    id: crate::tools::types::ToolInvocationId::Agent {
                        call_id: ToolCallId::new("read-after-cancel"),
                    },
                    tool_id: ToolId::new("tool-read"),
                    tool_name: "read".into(),
                    mode: ToolInvocationMode::Foreground,
                    arguments: serde_json::json!({"path": path}),
                },
                ToolExecutionContext::new(
                    fixture.registry.conversation_id(),
                    None,
                    cancellation,
                    &resources.workspace,
                    &NoopProgress,
                    &resources.artifacts,
                    &resources.tool_output,
                    &environment,
                ),
            )
            .completion
            .await;
        assert_eq!(read.status, ToolExecutionStatus::Success);
        assert!(
            matches!(&read.content[..], [crate::tools::types::ToolResultContent::Text(text)] if text.text.is_empty())
        );
        assert!(!workspace.join("started").exists());
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn accepted_bash_cancelled_before_executor_construction_settles_output() {
        cancel_accepted_bash(BashCancellationWindow::ExecutorConstruction).await;
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn accepted_bash_cancelled_before_first_operation_poll_settles_output() {
        cancel_accepted_bash(BashCancellationWindow::OperationPoll).await;
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn accepted_bash_cancelled_before_start_keeps_the_empty_output_readable() {
        cancel_accepted_bash(BashCancellationWindow::ClientStart).await;
    }

    /// The deterministic Issue #86 end-to-end regression: a background Bash
    /// execution advertises its absolute live-output path in the accepted
    /// result, the committed output is observable through the ordinary
    /// native Read tool WHILE the process is still running, and the
    /// terminal settlement reuses the exact same path as the complete
    /// output — one file, one identity, no duplicate output authority.
    #[cfg(unix)]
    #[allow(clippy::too_many_lines)] // one deterministic end-to-end lifecycle
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn background_live_output_is_readable_while_running_and_reused_at_settlement() {
        use crate::tools::types::ToolResultContent;
        use sha2::Digest as _;

        let mut fixture = registry("conv_0907d190-8db0-7774-9bd6-d370a8da311c");
        fixture
            .registry
            .bind_job_owner(
                crate::runtime::identity::AgentId::new("job-owner"),
                Vec::new,
            )
            .unwrap();
        let logical = fixture.registry.resources().workspace.root().to_path_buf();
        let private = (cfg!(target_os = "linux")
            && std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some())
        .then(|| tempfile::tempdir().expect("Client mount source"));
        let physical = private
            .as_ref()
            .map_or(logical.as_path(), tempfile::TempDir::path);
        let execution = crate::session_execution_support::ExecutionFixture::with_mount_view(
            &logical,
            private.as_ref().map(tempfile::TempDir::path),
        );
        fixture
            .registry
            .resources
            .workspace
            .bind_execution_scope(Some(execution.scope.clone()));
        let workspace = fixture.registry.resources().workspace.clone();
        let tool_output = fixture.registry.resources().tool_output.clone();
        let fifo = physical.join("control.fifo");
        nix::unistd::mkfifo(
            &fifo,
            nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
        )
        .expect("mkfifo");
        let signal = crate::runtime::CancellationSignal::new();
        let cancellation = crate::runtime::ExecutionCancellation::detached(
            signal.clone(),
            CancellationReason::UserRequested,
        );
        let environment = ToolEnvironment::new();
        let tool_context = || {
            ToolExecutionContext::new(
                fixture.registry.conversation_id(),
                None,
                cancellation.clone(),
                &workspace,
                &NoopProgress,
                &fixture.registry.resources().artifacts,
                &tool_output,
                &environment,
            )
        };
        let mut write = tool_context();
        let artifacts = &fixture.registry.resources().artifacts;
        let id = artifacts.put_bounded(b"line-A\n").unwrap();
        let args = serde_json::json!({"path": "input.txt", "content": {
            "artifact_id": id, "bytes": 7, "sha256": format!("{:x}", sha2::Sha256::digest(b"line-A\n"))
        }});
        write.bound_mutation = crate::tools::native::support::bind_invocation_mutation_target(
            &crate::tools::types::ToolOrigin::Builtin,
            "write",
            &args,
            &workspace,
            &tool_output,
            artifacts,
            &cancellation,
        )
        .await
        .expect("Client write preflight");
        assert_eq!(
            write
                .bound_mutation
                .as_ref()
                .unwrap()
                .review
                .as_ref()
                .unwrap()["content"],
            "line-A\n"
        );
        let result = crate::tools::native::WriteTool
            .start(
                ToolInvocation {
                    id: crate::tools::types::ToolInvocationId::Agent {
                        call_id: ToolCallId::new("call-write"),
                    },
                    tool_id: ToolId::new("tool-write"),
                    tool_name: "write".into(),
                    mode: ToolInvocationMode::Foreground,
                    arguments: args,
                },
                write,
            )
            .completion
            .await;
        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(
            std::fs::read(physical.join("input.txt")).unwrap(),
            b"line-A\n"
        );
        let read = crate::tools::native::ReadTool
            .start(
                ToolInvocation {
                    id: crate::tools::types::ToolInvocationId::Agent {
                        call_id: ToolCallId::new("call-input-read"),
                    },
                    tool_id: ToolId::new("tool-read"),
                    tool_name: "read".into(),
                    mode: ToolInvocationMode::Foreground,
                    arguments: serde_json::json!({"path": "input.txt", "offset": 1, "limit": 2}),
                },
                tool_context(),
            )
            .completion
            .await;
        assert_eq!(read.status, ToolExecutionStatus::Success);
        assert!(
            matches!(&read.content[..], [ToolResultContent::Text(text)] if text.text == "line-A\n")
        );
        if private.is_some() {
            assert!(!logical.join("input.txt").exists());
        }
        let command =
            "cat input.txt; read -r _ < control.fifo; printf 'line-B\n'; printf done > bash-marker";
        let invocation = ToolInvocation {
            id: crate::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("call-live"),
            },
            tool_id: ToolId::new("tool-bash"),
            tool_name: "bash".to_owned(),
            mode: ToolInvocationMode::Background,
            arguments: serde_json::json!({"command": command}),
        };
        let prepared = fixture
            .registry
            .prepare_native_bash(&invocation, ToolEnvironment::new(), &cancellation)
            .await
            .expect("Client registers the command and creates its live output");
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("commit");
        let BackgroundDispatchOutcome::Accepted {
            execution_id,
            job_id,
            result,
        } = outcome
        else {
            panic!("accepted");
        };
        let accepted = match &result.content[0] {
            ToolResultContent::Json { value } => value.clone(),
            other => panic!("expected JSON, got {other:?}"),
        };
        let output_path = accepted["full_output_path"]
            .as_str()
            .expect("the advertised live-output locator")
            .to_owned();

        // Observe the committed first fragment. The FIFO prevents settlement at
        // every iteration, regardless of how long the first append takes.
        let output = crate::tools::native::bash_operation_at(std::path::Path::new(&output_path))
            .expect("Client output identity");
        tokio::time::timeout(TEST_LIVENESS_GUARD, async {
            loop {
                let page = execution
                    .scope
                    .read_bash_output(
                        output.clone(),
                        fixture.registry.conversation_id().as_str().to_owned(),
                        1,
                        None,
                        &cancellation,
                    )
                    .await
                    .expect("allocated live output remains readable");
                if page.text == "line-A\n" {
                    break;
                }
                assert!(page.text.is_empty(), "unexpected prefix {:?}", page.text);
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the first fragment commits");
        let first = fixture.registry.job_output(job_id, None).await.unwrap();
        assert_eq!(first.output, "line-A\n");
        assert_eq!(
            first,
            fixture.registry.job_output(job_id, None).await.unwrap()
        );
        assert!(
            fixture
                .registry
                .snapshot(&execution_id)
                .expect("snapshot")
                .state
                .is_active()
        );
        let foreign = execution
            .scope
            .read_bash_output(
                output.clone(),
                "other-conversation".into(),
                1,
                None,
                &cancellation,
            )
            .await
            .unwrap_err();
        assert_eq!(foreign.kind(), std::io::ErrorKind::NotFound);

        // The ordinary native Read tool inspects the live output.
        let read_invocation = ToolInvocation {
            id: crate::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("call-read"),
            },
            tool_id: ToolId::new("tool-read"),
            tool_name: "read".to_owned(),
            mode: ToolInvocationMode::Foreground,
            arguments: serde_json::json!({"path": output_path}),
        };
        let read = crate::tools::native::ReadTool
            .start(read_invocation, tool_context())
            .completion
            .await;
        assert_eq!(read.status, ToolExecutionStatus::Success);
        let read_text = match &read.content[0] {
            ToolResultContent::Text(text) => text.text.clone(),
            other => panic!("read returns text, got {other:?}"),
        };
        assert_eq!(
            read_text, "line-A\n",
            "Read observes the committed prefix while the execution runs"
        );

        // Grep searches the same live file while the execution runs.
        let grep_invocation = ToolInvocation {
            id: crate::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("call-grep"),
            },
            tool_id: ToolId::new("tool-grep"),
            tool_name: "grep".to_owned(),
            mode: ToolInvocationMode::Foreground,
            arguments: serde_json::json!({
                "pattern": "line-A",
                "literal": true,
                "path": output_path,
            }),
        };
        let grep = crate::tools::native::GrepTool
            .start(grep_invocation, tool_context())
            .completion
            .await;
        assert_eq!(grep.status, ToolExecutionStatus::Success);
        let grep_text = match &grep.content[0] {
            ToolResultContent::Text(text) => text.text.clone(),
            other => panic!("grep returns text, got {other:?}"),
        };
        assert_eq!(
            grep_text,
            format!(
                "{}:1: line-A",
                std::path::Path::new(&output_path)
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
            ),
            "Grep finds the committed prefix in the live file while the execution runs"
        );

        // Release the barrier; the execution completes and its terminal
        // message reuses the SAME locator as the complete output.
        let fifo_path = fifo.clone();
        tokio::task::spawn_blocking(move || std::fs::write(fifo_path, "go\n"))
            .await
            .expect("fifo writer")
            .expect("release the barrier");
        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(terminal.state, BackgroundLifecycle::Succeeded);
        let result = terminal.result.expect("terminal result");
        // The complete-vs-partial output truth is the typed runtime-owned
        // continuation metadata; the tool-owned JSON carries no magic keys.
        let Some(ToolResultContent::Json { value: content }) = result.content.first() else {
            panic!("expected JSON content, got {:?}", result.content);
        };
        assert!(content.get("full_output").is_none(), "{content}");
        assert_eq!(
            result.managed_output.as_deref().cloned(),
            Some(crate::tools::types::ManagedOutputContinuation::Complete {
                locator: std::path::PathBuf::from(&output_path),
            }),
            "settlement reuses the dispatch-time live-output locator"
        );
        assert!(
            execution
                .scope
                .read_bash_output(
                    output,
                    fixture.registry.conversation_id().as_str().to_owned(),
                    1,
                    None,
                    &cancellation,
                )
                .await
                .is_err(),
            "settled output no longer consumes a Client capture"
        );
        let page = crate::tools::capture::open(
            &fixture.registry.resources().artifacts,
            std::path::Path::new(&output_path),
            &cancellation,
        )
        .await
        .unwrap()
        .expect("settled Session receipt")
        .lines(1, None)
        .unwrap();
        assert_eq!(page.text, "line-A\nline-B\n");
        let path = std::path::Path::new(&output_path);
        let denied = execution
            .scope
            .read_page(path, 1, None, false, &cancellation)
            .await
            .expect_err("private logs require the session receipt");
        assert_eq!(denied.kind(), std::io::ErrorKind::PermissionDenied);
        if private.is_some() {
            assert!(
                !path.exists(),
                "the Server cannot see the Client scratch mount"
            );
        }
        assert_eq!(
            std::fs::read(physical.join("bash-marker")).unwrap(),
            b"done"
        );
        if private.is_some() {
            assert!(!logical.join("bash-marker").exists());
        }
        // No foreground-style result spill was created for the same payload.
        assert!(
            std::fs::read_dir(tool_output.root().unwrap())
                .expect("results dir")
                .find(|entry| entry
                    .as_ref()
                    .is_ok_and(|entry| entry.file_name().to_string_lossy().starts_with("r-")))
                .is_none(),
            "background output never becomes a second result spill"
        );
        // The canonical terminal inbound message carries the same locator
        // and stays text-only.
        let batch = fixture
            .mailbox
            .select_pending_batch()
            .expect("select")
            .expect("terminal batch");
        let message = batch.items()[0].message();
        let text = match &message.content[..] {
            [crate::message::types::UserContentBlock::Text(text)] => text.text.clone(),
            blocks => panic!("the terminal inbound is text-only: {blocks:?}"),
        };
        assert!(text.contains("settled: succeeded"), "{text}");
        assert!(
            text.contains(&format!("Complete output: {output_path}")),
            "{text}"
        );
        assert!(!text.contains("line-A"), "{text}");
    }

    /// A background execution with tiny output still owns its live-output
    /// file from dispatch on: the "small output creates no file" contract
    /// applies to foreground overflow storage, never to the background
    /// live-output channel.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn small_background_output_still_owns_a_live_output_file() {
        use crate::tools::types::ToolResultContent;

        let fixture = registry("conv_e7ec41bc-3788-7c33-8aae-3434a8061b4a");
        let executor: Arc<dyn ToolExecutor> =
            Arc::new(crate::tools::native::FixtureBashTool::with_test_control(
                crate::tools::native::BashTestControl::new(),
            ));
        let invocation = ToolInvocation {
            id: crate::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("call-tiny"),
            },
            tool_id: ToolId::new("tool-bash"),
            tool_name: "bash".to_owned(),
            mode: ToolInvocationMode::Background,
            arguments: serde_json::json!({"command": "echo hello"}),
        };
        let prepared = fixture
            .registry
            .prepare_dispatch(&invocation, &executor, ToolEnvironment::new())
            .expect("prepare");
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("commit");
        let BackgroundDispatchOutcome::Accepted {
            execution_id,
            job_id: _,
            result,
        } = outcome
        else {
            panic!("accepted");
        };
        let accepted = match &result.content[0] {
            ToolResultContent::Json { value } => value.clone(),
            other => panic!("expected JSON, got {other:?}"),
        };
        let output_path = accepted["full_output_path"].as_str().expect("output_path");
        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(terminal.state, BackgroundLifecycle::Succeeded);
        let result = terminal.result.expect("terminal result");
        // Tiny output is not truncated, yet the typed live-output locator is
        // the same one the dispatch advertised.
        assert!(result.truncation.is_none());
        assert_eq!(
            result.managed_output.as_deref().cloned(),
            Some(crate::tools::types::ManagedOutputContinuation::Complete {
                locator: std::path::PathBuf::from(output_path),
            }),
            "even tiny background output reuses the dispatch-time locator"
        );
        assert_eq!(
            std::fs::read_to_string(output_path).expect("output"),
            "hello\n"
        );
        assert!(
            std::fs::read_dir(fixture.registry.resources().tool_output.root().unwrap())
                .expect("results dir")
                .find(|e| e
                    .as_ref()
                    .is_ok_and(|e| e.file_name().to_string_lossy().starts_with("r-")))
                .is_none(),
            "no result spill exists for tiny background output"
        );
    }

    /// A background output-storage failure after the dispatch advertised
    /// the path is never papered over by a zero exit code: the execution
    /// settles Failed, the result names the file as honestly PARTIAL
    /// output, and no "complete output" claim exists anywhere.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_background_output_write_failure_is_truthful_at_settlement() {
        use crate::tools::types::ToolResultContent;

        let fixture = registry("conv_49f5727e-5c61-7861-92e5-e1f0c3538e94");
        let tool_output = fixture.registry.resources().tool_output.clone();
        // Every append to the live-output file fails.
        tool_output.fail_writes_after(0);
        let executor: Arc<dyn ToolExecutor> =
            Arc::new(crate::tools::native::FixtureBashTool::with_test_control(
                crate::tools::native::BashTestControl::new(),
            ));
        let invocation = ToolInvocation {
            id: crate::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("call-sink-fail"),
            },
            tool_id: ToolId::new("tool-bash"),
            tool_name: "bash".to_owned(),
            mode: ToolInvocationMode::Background,
            arguments: serde_json::json!({"command": "printf 'partial-line\n'"}),
        };
        let prepared = fixture
            .registry
            .prepare_dispatch(&invocation, &executor, ToolEnvironment::new())
            .expect("prepare");
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("commit");
        let BackgroundDispatchOutcome::Accepted {
            execution_id,
            job_id: _,
            result,
        } = outcome
        else {
            panic!("accepted");
        };
        let advertised = match &result.content[0] {
            ToolResultContent::Json { value } => value["full_output_path"]
                .as_str()
                .expect("output_path")
                .to_owned(),
            other => panic!("expected JSON, got {other:?}"),
        };

        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(
            terminal.state,
            BackgroundLifecycle::Failed,
            "a zero exit code never papers over output-storage failure"
        );
        let result = terminal.result.expect("terminal result");
        let ToolExecutionStatus::Failed { error } = &result.status else {
            panic!("the execution settles Failed, got {:?}", result.status);
        };
        assert!(error.contains("output capture"), "{error}");
        // The typed continuation is honestly Partial: the partial file is
        // the same advertised path, never a complete-output claim.
        let Some(crate::tools::types::ManagedOutputContinuation::Partial {
            locator,
            diagnostic,
        }) = result.managed_output.as_deref()
        else {
            panic!(
                "the continuation is explicitly partial, got {:?}",
                result.managed_output
            );
        };
        assert_eq!(
            locator.to_str().expect("utf8 path"),
            advertised,
            "the partial file is the same advertised path"
        );
        assert!(
            diagnostic.contains("background result output"),
            "the diagnostic names the output-storage failure: {diagnostic}"
        );

        // The canonical terminal message is truthful too: it names the
        // partial file and never claims complete output.
        let batch = fixture
            .mailbox
            .select_pending_batch()
            .expect("select")
            .expect("terminal batch");
        let message = batch.items()[0].message();
        let text = match &message.content[..] {
            [crate::message::types::UserContentBlock::Text(text)] => text.text.clone(),
            blocks => panic!("the terminal inbound is text-only: {blocks:?}"),
        };
        assert!(text.contains("settled: failed"), "{text}");
        assert!(
            text.contains(&format!("Partial output only: {advertised}")),
            "the partial locator survives bounding: {text}"
        );
        assert!(!text.contains("Complete output:"), "{text}");
    }

    /// A background sink-OPEN failure after the dispatch advertised the
    /// path never forgets the runtime-owned output lifecycle (Issue #86):
    /// the execution settles Failed, and the typed continuation retains
    /// the exact advertised locator as explicitly PARTIAL — never
    /// complete, never `None`, never hidden inside an error string.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::too_many_lines)] // the settlement assertion is deliberately exhaustive
    async fn a_background_sink_open_failure_retains_the_advertised_locator_as_partial() {
        let fixture = registry("conv_f1048835-d941-7b66-9ca2-d9571392b3d1");
        let executor: Arc<dyn ToolExecutor> =
            Arc::new(crate::tools::native::FixtureBashTool::with_test_control(
                crate::tools::native::BashTestControl::new(),
            ));
        let invocation = ToolInvocation {
            id: crate::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("call-sink-open"),
            },
            tool_id: ToolId::new("tool-bash"),
            tool_name: "bash".to_owned(),
            mode: ToolInvocationMode::Background,
            arguments: serde_json::json!({"command": "echo never-started"}),
        };
        let prepared = fixture
            .registry
            .prepare_dispatch(&invocation, &executor, ToolEnvironment::new())
            .expect("prepare");
        // The dispatch owns the live-output file from here on; force the
        // executor's sink open to fail deterministically AFTER the
        // allocation, before the executor task starts.
        fixture
            .registry
            .resources()
            .tool_output
            .set_force_open_failures(true);
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("commit");
        let BackgroundDispatchOutcome::Accepted {
            execution_id,
            job_id: _,
            result,
        } = outcome
        else {
            panic!("accepted");
        };
        let accepted = match &result.content[0] {
            ToolResultContent::Json { value } => value.clone(),
            other => panic!("expected JSON, got {other:?}"),
        };
        let advertised = accepted["full_output_path"]
            .as_str()
            .expect("the advertised live-output locator")
            .to_owned();

        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(
            terminal.state,
            BackgroundLifecycle::Failed,
            "a sink-open failure settles the execution Failed"
        );
        let result = terminal.result.expect("terminal result");
        let ToolExecutionStatus::Failed { error } = &result.status else {
            panic!("the execution settles Failed, got {:?}", result.status);
        };
        assert!(error.contains("cannot be opened"), "{error}");
        // The typed metadata retains exactly the advertised locator as
        // explicitly partial — output storage was unreliable, so the file
        // can never be claimed complete.
        let Some(crate::tools::types::ManagedOutputContinuation::Partial {
            locator,
            diagnostic,
        }) = result.managed_output.as_deref()
        else {
            panic!(
                "the advertised locator survives as typed PARTIAL, got {:?}",
                result.managed_output
            );
        };
        assert_eq!(
            locator.to_str().expect("utf8 path"),
            advertised,
            "the exact dispatch locator is retained"
        );
        assert!(
            diagnostic.contains("cannot be opened"),
            "the diagnostic names the storage failure: {diagnostic}"
        );
        // The canonical terminal message repeats the exact locator,
        // labels it truthfully, and never claims complete output.
        let batch = fixture
            .mailbox
            .select_pending_batch()
            .expect("select")
            .expect("terminal batch");
        let message = batch.items()[0].message();
        let text = match &message.content[..] {
            [crate::message::types::UserContentBlock::Text(text)] => text.text.clone(),
            blocks => panic!("the terminal inbound is text-only: {blocks:?}"),
        };
        assert!(text.contains("settled: failed"), "{text}");
        assert!(
            text.contains(&format!("Partial output only: {advertised}")),
            "the terminal message repeats the exact locator as partial: {text}"
        );
        assert!(!text.contains("Complete output:"), "{text}");
        assert!(
            std::fs::read_dir(fixture.registry.resources().tool_output.root().unwrap())
                .expect("results dir")
                .find(|e| e
                    .as_ref()
                    .is_ok_and(|e| e.file_name().to_string_lossy().starts_with("r-")))
                .is_none(),
            "no second result spill exists"
        );
    }

    /// A supervisor spawn failure before any subprocess exists: the
    /// execution settles Failed, and because no textual output could have
    /// been produced and output storage is healthy (the sink was open),
    /// the empty live-output file is the COMPLETE observation of the
    /// execution's textual output — status and output completeness are
    /// independent axes.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_background_spawn_failure_settles_failed_with_complete_empty_output() {
        let fixture = registry("conv_b5ff86eb-e225-7696-b2d4-ec5c80cb094a");
        let executor: Arc<dyn ToolExecutor> =
            Arc::new(crate::tools::native::FixtureBashTool::with_test_control(
                crate::tools::native::BashTestControl::new().fail_supervisor_spawn(),
            ));
        let invocation = ToolInvocation {
            id: crate::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("call-spawn-fail"),
            },
            tool_id: ToolId::new("tool-bash"),
            tool_name: "bash".to_owned(),
            mode: ToolInvocationMode::Background,
            arguments: serde_json::json!({"command": "echo never-started"}),
        };
        let prepared = fixture
            .registry
            .prepare_dispatch(&invocation, &executor, ToolEnvironment::new())
            .expect("prepare");
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("commit");
        let BackgroundDispatchOutcome::Accepted {
            execution_id,
            job_id: _,
            result,
        } = outcome
        else {
            panic!("accepted");
        };
        let accepted = match &result.content[0] {
            ToolResultContent::Json { value } => value.clone(),
            other => panic!("expected JSON, got {other:?}"),
        };
        let advertised = accepted["full_output_path"]
            .as_str()
            .expect("the advertised live-output locator")
            .to_owned();

        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(terminal.state, BackgroundLifecycle::Failed);
        let result = terminal.result.expect("terminal result");
        assert!(
            matches!(result.status, ToolExecutionStatus::Failed { .. }),
            "the execution settles Failed, got {:?}",
            result.status
        );
        // The injected spawn failure fires before the supervisor process
        // exists, so no subprocess output could have existed: the empty
        // advertised file is the complete textual output.
        assert_eq!(
            result.managed_output.as_deref().cloned(),
            Some(crate::tools::types::ManagedOutputContinuation::Complete {
                locator: std::path::PathBuf::from(&advertised),
            }),
            "Failed execution + complete empty output channel"
        );
        assert_eq!(
            std::fs::read(&advertised).expect("the advertised file exists"),
            b"",
            "the live-output file exists and is empty"
        );
        let batch = fixture
            .mailbox
            .select_pending_batch()
            .expect("select")
            .expect("terminal batch");
        let message = batch.items()[0].message();
        let text = match &message.content[..] {
            [crate::message::types::UserContentBlock::Text(text)] => text.text.clone(),
            blocks => panic!("the terminal inbound is text-only: {blocks:?}"),
        };
        assert!(text.contains("settled: failed"), "{text}");
        assert!(
            text.contains(&format!("Complete output: {advertised}")),
            "the terminal inbound repeats the exact locator: {text}"
        );
        assert!(
            std::fs::read_dir(fixture.registry.resources().tool_output.root().unwrap())
                .expect("results dir")
                .find(|e| e
                    .as_ref()
                    .is_ok_and(|e| e.file_name().to_string_lossy().starts_with("r-")))
                .is_none(),
            "no second result spill exists"
        );
    }

    /// The earliest normal Bash return path — input parsing — also runs
    /// after background ownership committed: the execution settles Failed
    /// with the advertised locator still participating in the typed
    /// settlement (complete empty output, storage healthy); no generic
    /// `managed_output: None` escape exists post-accept.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_background_input_parse_failure_retains_the_advertised_locator() {
        let fixture = registry("conv_33e74e7d-4e40-7170-bd4a-d375953c6cc9");
        let executor: Arc<dyn ToolExecutor> =
            Arc::new(crate::tools::native::FixtureBashTool::with_test_control(
                crate::tools::native::BashTestControl::new(),
            ));
        let invocation = ToolInvocation {
            id: crate::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("call-parse-fail"),
            },
            tool_id: ToolId::new("tool-bash"),
            tool_name: "bash".to_owned(),
            mode: ToolInvocationMode::Background,
            // No `command`: BashInput parsing fails after the dispatch
            // committed.
            arguments: serde_json::json!({}),
        };
        let prepared = fixture
            .registry
            .prepare_dispatch(&invocation, &executor, ToolEnvironment::new())
            .expect("prepare");
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("commit");
        let BackgroundDispatchOutcome::Accepted {
            execution_id,
            job_id: _,
            result,
        } = outcome
        else {
            panic!("accepted");
        };
        let accepted = match &result.content[0] {
            ToolResultContent::Json { value } => value.clone(),
            other => panic!("expected JSON, got {other:?}"),
        };
        let advertised = accepted["full_output_path"]
            .as_str()
            .expect("the advertised live-output locator")
            .to_owned();

        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(terminal.state, BackgroundLifecycle::Failed);
        let result = terminal.result.expect("terminal result");
        assert!(
            matches!(result.status, ToolExecutionStatus::Failed { .. }),
            "a parse failure settles Failed, got {:?}",
            result.status
        );
        assert_eq!(
            result.managed_output.as_deref().cloned(),
            Some(crate::tools::types::ManagedOutputContinuation::Complete {
                locator: std::path::PathBuf::from(&advertised),
            }),
            "the advertised locator participates in the typed settlement"
        );
        assert_eq!(
            std::fs::read(&advertised).expect("the advertised file exists"),
            b"",
            "no subprocess output could exist: the file is empty"
        );
        let batch = fixture
            .mailbox
            .select_pending_batch()
            .expect("select")
            .expect("terminal batch");
        let message = batch.items()[0].message();
        let text = match &message.content[..] {
            [crate::message::types::UserContentBlock::Text(text)] => text.text.clone(),
            blocks => panic!("the terminal inbound is text-only: {blocks:?}"),
        };
        assert!(text.contains("settled: failed"), "{text}");
        assert!(
            text.contains(&format!("Complete output: {advertised}")),
            "the terminal publication repeats the same locator: {text}"
        );
        assert!(
            std::fs::read_dir(fixture.registry.resources().tool_output.root().unwrap())
                .expect("results dir")
                .find(|e| e
                    .as_ref()
                    .is_ok_and(|e| e.file_name().to_string_lossy().starts_with("r-")))
                .is_none(),
            "no duplicate result spill exists"
        );
    }

    /// Result bounding never truncates away the runtime-owned continuation
    /// metadata: an escape-expensive oversized body (JSON control
    /// characters cost six bytes each) stays within the projection bound,
    /// and the exact output locator — rendered
    /// from the TYPED metadata, not from tool-owned JSON keys — survive in
    /// the canonical terminal message.
    #[test]
    fn the_terminal_projection_retains_the_locator_under_bounding() {
        let path = "/tmp/rx-0000000000000001/e-0000000000000009.output";
        // \u0001 serializes as \u0001 in JSON (6 chars per byte): an
        // escape-expensive body that crosses the projection bound many
        // times over.
        let expensive = "\u{1}".repeat(crate::tools::limits::MAX_MODEL_TOOL_RESULT_BYTES / 2);
        let result = ToolExecutionResult {
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            status: ToolExecutionStatus::Success,
            content: vec![crate::tools::types::ToolResultContent::Json {
                value: serde_json::json!({
                    "exit_code": 0,
                    "stdout": "",
                    "stderr": "",
                    "combined": expensive,
                }),
            }],
            duration_ms: 0,
            exit_code: Some(0),
            artifacts: Vec::new(),
            truncation: None,
            workflow: None,
            managed_output: Some(Box::new(
                crate::tools::types::ManagedOutputContinuation::Complete {
                    locator: std::path::PathBuf::from(path),
                },
            )),
        };
        // The exact, directly testable bound: the result PROJECTION never
        // exceeds MAX_MODEL_TOOL_RESULT_BYTES, continuation included.
        let projection = result.model_facing_projection().as_text();
        assert!(
            projection.len() <= crate::tools::limits::MAX_MODEL_TOOL_RESULT_BYTES,
            "the projection — body plus continuation — stays within the exact bound: {} bytes",
            projection.len()
        );
        // The canonical message is the fixed-format outer header plus the
        // bounded projection; the header's only variable parts are the
        // runtime-generated execution id and the registry-resolved tool
        // name.
        let message = super::terminal_inbound_message(
            &ToolExecutionId::new("exec_01900000-0000-7000-8000-000000000009"),
            JobId::FIRST,
            "bash",
            false,
            BackgroundLifecycle::Succeeded,
            &result,
            chrono::Utc::now(),
        );
        let text = match &message.content[..] {
            [crate::message::types::UserContentBlock::Text(text)] => text.text.clone(),
            blocks => panic!("text-only: {blocks:?}"),
        };
        let header = "Job 1000 (bash) settled: succeeded\n\nResult:\n";
        assert!(
            text.starts_with(header),
            "the fixed-format outer header frames the projection: {text}"
        );
        assert_eq!(
            text.len(),
            header.len() + projection.len(),
            "the canonical message is exactly the header plus the bounded projection"
        );
        assert!(
            text.contains(&format!("Complete output: {path}")),
            "the exact locator survives bounding"
        );
        assert!(
            !text.contains(&"\u{1}".repeat(4096)),
            "the full oversized body is never duplicated into canonical history"
        );
    }

    /// Arbitrary tool-owned JSON is NEVER reinterpreted as runtime
    /// managed-output metadata: a result whose tool-owned JSON happens to
    /// contain properties named `full_output`, `partial_output`, or `note`
    /// (ordinary business-domain data an MCP/Python/plugin tool may legally
    /// return) projects those properties verbatim inside the body, and no
    /// synthetic continuation section is created from them.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn arbitrary_tool_json_is_never_reinterpreted_as_continuation_metadata() {
        let fixture = registry("conv_5e7d13ff-6d5d-77fb-8d90-d430583c99da");
        let business = serde_json::json!({
            "full_output": "business-full-output",
            "partial_output": 123,
            "note": "business-owned-note",
            "nested": { "full_output": "nested-business-value" },
            "score": 0.91,
        });
        let executor: Arc<dyn ToolExecutor> = Arc::new(InstantExecutor(ToolExecutionResult {
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            status: ToolExecutionStatus::Success,
            content: vec![crate::tools::types::ToolResultContent::Json {
                value: business.clone(),
            }],
            duration_ms: 0,
            exit_code: None,
            artifacts: Vec::new(),
            truncation: None,
            workflow: None,
            managed_output: None,
        }));
        let prepared = fixture
            .registry
            .prepare_dispatch(
                &background_invocation("business"),
                &executor,
                ToolEnvironment::new(),
            )
            .unwrap();
        let outcome = fixture
            .registry
            .commit_dispatch(
                prepared,
                &crate::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("commit");
        let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
            panic!("accepted");
        };
        let terminal = wait_for_terminal(&fixture, &execution_id).await;
        assert_eq!(terminal.state, BackgroundLifecycle::Succeeded);

        // The generic terminal publication owner itself: the canonical
        // terminal inbound preserves every tool-owned property verbatim.
        let batch = fixture
            .mailbox
            .select_pending_batch()
            .expect("select")
            .expect("terminal batch");
        let message = batch.items()[0].message();
        let text = match &message.content[..] {
            [crate::message::types::UserContentBlock::Text(text)] => text.text.clone(),
            blocks => panic!("the terminal inbound is text-only: {blocks:?}"),
        };
        let compact = serde_json::to_string(&business).expect("compact json");
        assert!(
            text.contains(&compact),
            "no tool-owned property is removed or converted: {text}"
        );
        assert!(
            text.contains("business-owned-note"),
            "a tool-owned `note` stays ordinary JSON content: {text}"
        );
        // No synthetic continuation section was created from the
        // business-domain keys: neither a locator line nor a Read/Grep
        // guidance sentence references them.
        assert!(
            !text.contains("Complete output:"),
            "no synthetic complete-output section: {text}"
        );
        assert!(
            !text.contains("Partial output only:"),
            "no synthetic partial-output section: {text}"
        );
        assert!(
            !text.contains("Complete output: business-full-output"),
            "the business value is never rendered as an output locator: {text}"
        );
    }

    /// The continuation itself can never exceed the projection bound: even
    /// an enormous, byte-expensive continuation diagnostic (many times
    /// `MAX_MODEL_TOOL_RESULT_BYTES`) is bounded, while the exact absolute
    /// locator and the Partial/Complete labelling survive.
    #[test]
    fn the_continuation_cannot_exceed_the_projection_bound() {
        let bound = crate::tools::limits::MAX_MODEL_TOOL_RESULT_BYTES;
        let path = "/tmp/rx-0000000000000001/e-0000000000000007.output";
        // A byte-expensive diagnostic: every 'é' costs two bytes, and the
        // payload is many times the projection bound.
        let enormous = "é".repeat(bound * 4);
        let result = ToolExecutionResult {
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            status: ToolExecutionStatus::Failed {
                error: "output capture failed".to_owned(),
            },
            content: vec![crate::tools::types::ToolResultContent::Json {
                value: serde_json::json!({ "combined": "tail preview" }),
            }],
            duration_ms: 0,
            exit_code: Some(0),
            artifacts: Vec::new(),
            truncation: None,
            workflow: None,
            managed_output: Some(Box::new(
                crate::tools::types::ManagedOutputContinuation::Partial {
                    locator: std::path::PathBuf::from(path),
                    diagnostic: enormous.clone(),
                },
            )),
        };
        let projection = result.model_facing_projection().as_text();
        assert!(
            projection.len() <= bound,
            "the complete projection stays inside the exact bound: {} bytes",
            projection.len()
        );
        assert!(
            projection.contains(&format!("Partial output only: {path}")),
            "the exact absolute locator remains present"
        );
        assert!(
            projection.contains("does NOT hold the complete output"),
            "the partial labelling survives"
        );
        // The oversized diagnostic is bounded at the continuation
        // diagnostic cap — no unbounded duplication enters canonical
        // history.
        let cap = crate::tools::limits::MAX_OUTPUT_CONTINUATION_DIAGNOSTIC_BYTES;
        assert!(
            !projection.contains(&"é".repeat(cap)),
            "the diagnostic is bounded: at most {cap} bytes of it survive"
        );
        assert!(
            projection.contains("Diagnostic: "),
            "the bounded diagnostic is still presented"
        );

        // A pathological over-long locator (longer than the whole bound)
        // is handled explicitly and deterministically: the projection is
        // still bounded rather than silently breaking the invariant.
        let giant_locator = format!("/{}", "a".repeat(bound * 2));
        let pathological = ToolExecutionResult {
            deliveries: Vec::new(),
            workflow: None,
            managed_output: Some(Box::new(
                crate::tools::types::ManagedOutputContinuation::Complete {
                    locator: std::path::PathBuf::from(&giant_locator),
                },
            )),
            ..result.clone()
        };
        let projection = pathological.model_facing_projection().as_text();
        assert!(
            projection.len() <= bound,
            "even a pathological locator never breaks the bound: {} bytes",
            projection.len()
        );
    }
}

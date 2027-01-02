//! The closed, bounded Agent Status engine (Issues #129 and #130).
//!
//! Agent Status is optional, provider-independent runtime context for an
//! already-established primary model turn. A settled tool batch can add
//! [`PostToolBatchOpportunity`](rustx_model::context::contribution::PostToolBatchOpportunity) to the next already-existing primary
//! step; it never schedules that step. The engine does not schedule work,
//! create a turn, or prolong an attempt:
//!
//! ```text
//! Admitted primary request with optional inbound and tool results
//!     -> capture authoritative state once
//!     -> evaluate frozen snapshots once
//!     -> validate the code-owned payload mapping
//!     -> apply module-local semantic bounds
//!     -> whole-section UTF-8-byte admission
//!     -> optional AgentStatus User context message
//! ```
//!
//! Built-in sections implement one internal capture/evaluation contract.
//! Composition supplies the section implementations, and the aggregator orders
//! them by their typed section identities. This is not an extension SDK.
//!
//! Optional acquisition/evaluation failures quarantine a section for the Attempt.
//! Invalid payloads, provenance, and persistence failures fail preparation.

use std::collections::HashSet;
use std::sync::Arc;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use chrono_tz::Tz;
use rustx_transcript::context::code_mode::CodeModeDirectory;
use rustx_transcript::context::status::CodeModeChange;
use rustx_transcript::context::status::TimeReminderReason;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::runtime::identity::MessageId;
#[cfg(test)]
use crate::tools::background::ConversationBackgroundRegistry;
use rustx_session::working_set::HistorySnapshot;
use rustx_transcript::context::status::{
    DelegatedWork, JobActivity, JobReminder, JobReminderReason, TodoReminderReason, WorkEvidence,
};
#[cfg(test)]
use rustx_transcript::message::types::AgentStatusGenerationMetadata;
use rustx_transcript::message::types::{AgentStatusModuleId, ContributionEmission, MessageBlock};
use rustx_transcript::tools::background::BackgroundExecutionSnapshot;
#[cfg(test)]
use rustx_transcript::tools::todo::TodoStatus;
use rustx_transcript::tools::todo::TodoStatusPresentation;
#[cfg(test)]
use rustx_transcript::tools::types::ToolProgress;

#[cfg(test)]
use rustx_transcript::tools::todo::{MAX_TODO_STATUS_TASKS, MAX_TODO_STATUS_TEXT_BYTES};

/// The maximum number of active executions the Background module presents.
pub const MAX_BACKGROUND_STATUS_EXECUTIONS: usize = 8;

use rustx_transcript::context::status::bound_background_snapshot;

use rustx_transcript::context::status::TODO_STATUS_EMISSION_KEY;

/// Substantive assistant messages between reminders for unfinished work.
pub const TODO_STATUS_REMINDER_PROGRESS_INTERVAL: usize = 8;
const TODO_CLEANUP_INTERVAL: usize = 2 * TODO_STATUS_REMINDER_PROGRESS_INTERVAL;

/// The final defensive Agent Status rendering bound, measured in UTF-8 bytes.
use rustx_transcript::context::status::GLOBAL_AGENT_STATUS_BYTE_CAP;

/// Time is refreshed when the latest visible Time contribution reaches this
/// age. The threshold is inclusive.
pub const TIME_REFRESH_INTERVAL: ChronoDuration = ChronoDuration::minutes(30);

const LONG_RUNNING: ChronoDuration = ChronoDuration::minutes(10);
const QUIET: ChronoDuration = ChronoDuration::minutes(5);

const DEFAULT_ENABLED: bool = true;

/// Status contributors available at an admitted model step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
#[derive(schemars::JsonSchema)]
pub struct AgentStatusConfig {
    /// The Time module configuration.
    #[serde(default)]
    pub time: TimeStatusConfig,
    /// The Background module configuration.
    #[serde(default)]
    pub background: BackgroundStatusConfig,
}

/// Configuration of the bounded Time status contributor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
#[derive(schemars::JsonSchema)]
pub struct TimeStatusConfig {
    /// Whether Time participates in an available Agent Status opportunity.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// The optional IANA timezone used only by Time presentation. Omitting it
    /// renders UTC.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    pub timezone: Option<Tz>,
}

impl TimeStatusConfig {
    /// The timezone this configuration actually renders in.
    ///
    /// See [`effective_status_timezone`]: the presentation owner and every
    /// authorization/identity decision read the same value, so "absent means
    /// UTC" cannot mean one thing at execution and another elsewhere.
    #[must_use]
    pub fn effective_timezone(&self) -> Tz {
        effective_status_timezone(self.timezone)
    }
}

/// The **effective** Time presentation timezone of an optional configured
/// zone.
///
/// ```text
/// effective_status_timezone(None)       = UTC
/// effective_status_timezone(Some(zone)) = zone
/// ```
///
/// This is the one owner of that rule. `render_instant` and the rendered
/// `Timezone:` label call it, so a caller that must decide what a
/// configuration *will do* — extension delegation authorization, the
/// effective child execution-profile digest — reaches exactly the runtime's
/// own answer instead of pattern-matching an `Option` and inventing a second
/// interpretation.
///
/// Note that `UTC` and `Etc/UTC` are distinct zones here, because they render
impl Default for TimeStatusConfig {
    fn default() -> Self {
        Self {
            enabled: DEFAULT_ENABLED,
            timezone: None,
        }
    }
}

/// Configuration of the bounded Background status contributor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
#[derive(schemars::JsonSchema)]
pub struct BackgroundStatusConfig {
    /// Whether Background participates in an available Agent Status opportunity.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

const fn default_enabled() -> bool {
    DEFAULT_ENABLED
}

impl Default for BackgroundStatusConfig {
    fn default() -> Self {
        Self {
            enabled: DEFAULT_ENABLED,
        }
    }
}

const fn status_module_section_id(id: AgentStatusModuleId) -> &'static str {
    match id {
        AgentStatusModuleId::Time => {
            rustx_transcript::context::status::AgentStatusSectionId::TEMPORAL
        }
        AgentStatusModuleId::Background => {
            rustx_transcript::context::status::AgentStatusSectionId::BACKGROUND_EXECUTION
        }
        AgentStatusModuleId::Todo => rustx_transcript::context::status::AgentStatusSectionId::TODO,
        AgentStatusModuleId::CodeMode => {
            rustx_transcript::context::status::AgentStatusSectionId::CODE_MODE
        }
    }
}

use rustx_model::context::contribution::ContributionOpportunities;
#[cfg(test)]
use rustx_model::context::contribution::{FreshInboundOpportunity, PostToolBatchOpportunity};

use rustx_transcript::context::status::{
    AgentStatus, AgentStatusSection, effective_status_timezone, render_agent_status,
    render_sections,
};

/// One canonical message body resolved for an active Surface identity.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceMessageView {
    /// The active Surface identity.
    pub id: MessageId,
    /// The immutable canonical body resolved from the Message Ledger.
    pub message: MessageBlock,
}

/// An invalid identity/body projection supplied to an Agent Status Surface
/// view boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentStatusSurfaceViewError {
    /// A frozen snapshot must contain one canonical body for every active
    /// identity.
    IdentityBodyCountMismatch {
        /// Number of active identities in the snapshot.
        active_message_ids: usize,
        /// Number of canonical bodies in the snapshot.
        messages: usize,
    },
    /// A keyed canonical body does not have the identity assigned to its
    /// active Surface position.
    IdentityBodyMismatch {
        /// Identity from the Surface projection.
        expected: MessageId,
        /// Identity found in the hydrated canonical body.
        actual: MessageId,
    },
}

impl core::fmt::Display for AgentStatusSurfaceViewError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::IdentityBodyCountMismatch {
                active_message_ids,
                messages,
            } => write!(
                f,
                "Agent Status Surface snapshot has {active_message_ids} identities and {messages} bodies"
            ),
            Self::IdentityBodyMismatch { expected, actual } => write!(
                f,
                "Agent Status Surface identity {expected} contains canonical body {actual}"
            ),
        }
    }
}

impl std::error::Error for AgentStatusSurfaceViewError {}

/// The finite immutable model-visible Surface projection used by Agent Status.
///
/// This value is built once at the status preparation boundary from one
/// Surface head and keyed Ledger hydration. It contains no authoritative
/// domain state and no durable emission history. The small latest-status index
/// is derived from the same private immutable message slice; it is not a
/// second mutable Surface authority. There is no public constructor that can
/// bypass the identity/body validation.
///
/// The view's representation is intentionally private: callers can inspect a
/// frozen snapshot but cannot replace one of its identities, bodies, or
/// derived indexes after construction.
///
/// ```compile_fail
/// use rustx::context::AgentStatusSurfaceView;
///
/// fn mutate(view: &mut AgentStatusSurfaceView) {
///     view.revision = rustx_session::working_set::SurfaceRevision::INITIAL;
/// }
/// ```
///
/// ```rust
/// use rustx::context::AgentStatusSurfaceView;
/// use rustx_session::working_set::{WorkingSet, SurfaceRevision};
///
/// let state = WorkingSet::new();
/// let view = AgentStatusSurfaceView::from_snapshot(state.snapshot());
/// assert_eq!(view.revision(), SurfaceRevision::INITIAL);
/// assert_eq!(view.compaction_generation(), 0);
/// assert!(view.active_message_ids().is_empty());
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct AgentStatusSurfaceView {
    revision: rustx_session::working_set::SurfaceRevision,
    compaction_generation: u64,
    selection: rustx_session::working_set::selection::CanonicalSelection,
    latest_by_module: [Option<VisibleAgentStatus>; 4],
    restoring: bool,
}

/// The latest visible Agent Status generation containing one module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleAgentStatus {
    /// The canonical Agent Status message identity.
    pub message_id: MessageId,
    /// The structured generation timestamp.
    pub generated_at: DateTime<Utc>,
}

impl AgentStatusSurfaceView {
    /// Builds a Surface view from one already-frozen conversation snapshot.
    ///
    /// The snapshot has already established the Surface/Message Ledger read
    /// boundary. This constructor only derives the bounded semantic index.
    ///
    /// Canonical selection construction validates unique identity/body ownership.
    /// The captured immutable root already contains the exact status index.
    #[must_use]
    pub fn from_snapshot(snapshot: HistorySnapshot) -> Self {
        let latest_by_module = [
            AgentStatusModuleId::Time,
            AgentStatusModuleId::Background,
            AgentStatusModuleId::Todo,
            AgentStatusModuleId::CodeMode,
        ]
        .map(|module| {
            snapshot
                .messages
                .latest_status(module)
                .map(|(message_id, generated_at)| VisibleAgentStatus {
                    message_id: message_id.clone(),
                    generated_at: *generated_at,
                })
        });
        Self {
            revision: snapshot.revision,
            compaction_generation: snapshot.compaction_generation,
            selection: snapshot.messages,
            latest_by_module,
            restoring: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        revision: rustx_session::working_set::SurfaceRevision,
        compaction_generation: u64,
        active_message_ids: &[MessageId],
        messages: &[SurfaceMessageView],
    ) -> Result<Self, AgentStatusSurfaceViewError> {
        if active_message_ids.len() != messages.len() {
            return Err(AgentStatusSurfaceViewError::IdentityBodyCountMismatch {
                active_message_ids: active_message_ids.len(),
                messages: messages.len(),
            });
        }
        let mut selection = rustx_session::working_set::selection::CanonicalSelection::default();
        for (id, message) in active_message_ids.iter().zip(messages.iter()) {
            if id != &message.id {
                return Err(AgentStatusSurfaceViewError::IdentityBodyMismatch {
                    expected: id.clone(),
                    actual: message.id.clone(),
                });
            }
            if id != message.message.id() {
                return Err(AgentStatusSurfaceViewError::IdentityBodyMismatch {
                    expected: id.clone(),
                    actual: message.message.id().clone(),
                });
            }
            selection.append(Arc::new(message.message.clone().into()));
        }
        Ok(Self::from_snapshot(HistorySnapshot {
            revision,
            compaction_generation,
            messages: selection,
        }))
    }

    /// The exact Surface revision represented by this view.
    #[must_use]
    pub fn revision(&self) -> rustx_session::working_set::SurfaceRevision {
        self.revision
    }

    /// The compaction generation represented by this view.
    #[must_use]
    pub fn compaction_generation(&self) -> u64 {
        self.compaction_generation
    }

    /// Canonical working-set identities in captured order.
    #[must_use]
    pub fn active_message_ids(&self) -> Vec<MessageId> {
        self.selection.ids()
    }

    /// Keyed canonical bodies in the same order as [`Self::active_message_ids`].
    #[must_use]
    pub fn messages(&self) -> Vec<SurfaceMessageView> {
        self.selection
            .iter()
            .map(|message| SurfaceMessageView {
                id: message.id().clone(),
                message: message.clone(),
            })
            .collect()
    }

    /// The latest visible Agent Status generation containing `module`.
    #[must_use]
    pub fn latest_status(&self, module: AgentStatusModuleId) -> Option<&VisibleAgentStatus> {
        self.latest_by_module[module_index(module)].as_ref()
    }

    /// Whether a visible Agent Status generation contains `module`.
    #[must_use]
    pub fn contains_status(&self, module: AgentStatusModuleId) -> bool {
        self.latest_status(module).is_some()
    }
}

const fn module_index(module: AgentStatusModuleId) -> usize {
    match module {
        AgentStatusModuleId::Time => 0,
        AgentStatusModuleId::Background => 1,
        AgentStatusModuleId::Todo => 2,
        AgentStatusModuleId::CodeMode => 3,
    }
}

/// The clock boundary of the Time module.
pub trait AgentStatusClock: Send + Sync {
    /// Returns the current UTC instant.
    fn now(&self) -> DateTime<Utc>;
}

/// The production UTC clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl AgentStatusClock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

trait AgentStatusSectionProducer: Send + Sync {
    fn id(&self) -> AgentStatusModuleId;
    fn enabled(&self) -> bool;
    fn interested_in(&self, opportunities: &ContributionOpportunities) -> bool;
    fn capture(
        &self,
        frozen: &AgentStatusEvaluationSnapshot<'_>,
    ) -> Result<CapturedStatusSection, ModuleFailurePhase>;
}

type CapturedStatusSection = Box<dyn FnOnce() -> Option<AgentStatusPayload> + Send>;

impl AgentStatusSectionProducer for TimeStatusModule {
    fn id(&self) -> AgentStatusModuleId {
        AgentStatusModuleId::Time
    }
    fn enabled(&self) -> bool {
        self.config.enabled
    }
    fn interested_in(&self, _: &ContributionOpportunities) -> bool {
        true
    }
    fn capture(
        &self,
        frozen: &AgentStatusEvaluationSnapshot<'_>,
    ) -> Result<CapturedStatusSection, ModuleFailurePhase> {
        let snapshot = Self::capture(frozen);
        let module = Self {
            config: self.config.clone(),
        };
        Ok(Box::new(move || module.evaluate(&snapshot)))
    }
}

impl AgentStatusSectionProducer for BackgroundStatusModule {
    fn id(&self) -> AgentStatusModuleId {
        AgentStatusModuleId::Background
    }
    fn enabled(&self) -> bool {
        self.config.enabled
    }
    fn interested_in(&self, _: &ContributionOpportunities) -> bool {
        true
    }
    fn capture(
        &self,
        frozen: &AgentStatusEvaluationSnapshot<'_>,
    ) -> Result<CapturedStatusSection, ModuleFailurePhase> {
        let snapshot = Self::capture(frozen);
        Ok(Box::new(move || Self::evaluate(&snapshot)))
    }
}

impl AgentStatusSectionProducer for TodoStatusModule {
    fn id(&self) -> AgentStatusModuleId {
        AgentStatusModuleId::Todo
    }
    fn enabled(&self) -> bool {
        true
    }
    fn interested_in(&self, _opportunities: &ContributionOpportunities) -> bool {
        true
    }
    fn capture(
        &self,
        frozen: &AgentStatusEvaluationSnapshot<'_>,
    ) -> Result<CapturedStatusSection, ModuleFailurePhase> {
        let snapshot = Self::capture(frozen);
        Ok(Box::new(move || Self::evaluate(snapshot)))
    }
}

struct CodeModeStatusModule;

impl AgentStatusSectionProducer for CodeModeStatusModule {
    fn id(&self) -> AgentStatusModuleId {
        AgentStatusModuleId::CodeMode
    }
    fn enabled(&self) -> bool {
        true
    }
    fn interested_in(&self, opportunities: &ContributionOpportunities) -> bool {
        !opportunities.is_empty()
    }
    fn capture(
        &self,
        frozen: &AgentStatusEvaluationSnapshot<'_>,
    ) -> Result<CapturedStatusSection, ModuleFailurePhase> {
        let changes = frozen
            .code_mode
            .map(|(previous, current)| directory_changes(previous, current));
        Ok(Box::new(move || {
            changes
                .filter(|changes| !changes.is_empty())
                .map(AgentStatusPayload::CodeMode)
        }))
    }
}

fn directory_changes(
    previous: &CodeModeDirectory,
    current: &CodeModeDirectory,
) -> Vec<CodeModeChange> {
    let mut changes = Vec::new();
    for name in current.withdrawn.difference(&previous.withdrawn) {
        changes.push(CodeModeChange::WithdrawnDirect { name: name.clone() });
    }
    for name in previous.withdrawn.difference(&current.withdrawn) {
        changes.push(CodeModeChange::RestoredDirect { name: name.clone() });
    }
    for name in previous.pending.difference(&current.pending) {
        changes.push(CodeModeChange::CancelledDirect { name: name.clone() });
    }
    for name in current.pending.difference(&previous.pending) {
        changes.push(CodeModeChange::PendingDirect { name: name.clone() });
    }
    for name in previous.namespaces.keys() {
        if !current.namespaces.contains_key(name) {
            changes.push(CodeModeChange::RemovedNamespace { name: name.clone() });
        }
    }
    changes.extend(
        previous
            .tools
            .difference(&current.tools)
            .cloned()
            .map(|name| CodeModeChange::RemovedTool { name }),
    );
    for (name, summary) in &current.namespaces {
        match previous.namespaces.get(name) {
            None => changes.push(CodeModeChange::AddedNamespace {
                name: name.clone(),
                summary: summary.clone(),
                contract: current.contracts.get(name).cloned(),
            }),
            Some(old)
                if old != summary
                    || previous.contracts.get(name) != current.contracts.get(name) =>
            {
                changes.push(CodeModeChange::UpdatedNamespace {
                    name: name.clone(),
                    summary: summary.clone(),
                    contract: current.contracts.get(name).cloned(),
                });
            }
            Some(_) => {}
        }
    }
    changes.extend(
        current
            .tools
            .difference(&previous.tools)
            .cloned()
            .map(|name| CodeModeChange::AddedTool { name }),
    );
    if previous.omitted != current.omitted {
        changes.push(CodeModeChange::Omitted {
            omitted: current.omitted,
        });
    }
    for entry in &previous.skills {
        if current
            .skills
            .binary_search_by(|new| new.name.cmp(&entry.name))
            .is_err()
        {
            changes.push(CodeModeChange::RemovedSkill {
                name: entry.name.clone(),
            });
        }
    }
    if previous.reader != current.reader {
        changes.push(CodeModeChange::SkillReader {
            reader: current.reader,
        });
    }
    for entry in &current.skills {
        if !previous
            .skills
            .binary_search_by(|old| old.name.cmp(&entry.name))
            .is_ok_and(|i| previous.skills[i] == *entry)
        {
            changes.push(CodeModeChange::AvailableSkill {
                entry: entry.clone(),
            });
        }
    }
    changes
}

struct TimeStatusModule {
    config: TimeStatusConfig,
}

impl TimeStatusModule {
    fn capture(frozen: &AgentStatusEvaluationSnapshot<'_>) -> TimeStatusSnapshot {
        TimeStatusSnapshot {
            current_time: frozen.now,
            compaction_generation: frozen.surface.compaction_generation(),
            latest_visible: frozen
                .surface
                .latest_status(AgentStatusModuleId::Time)
                .and_then(|latest| frozen.surface.selection.get(&latest.message_id))
                .and_then(MessageBlock::agent_status_metadata)
                .cloned(),
        }
    }

    fn evaluate(&self, snapshot: &TimeStatusSnapshot) -> Option<AgentStatusPayload> {
        let mut reasons = Vec::new();
        if let Some(latest) = &snapshot.latest_visible {
            let previous = latest.generated_at();
            let previous_zone = latest.timezone()?;
            let zone = self.config.effective_timezone();
            if latest.compaction_generation() != snapshot.compaction_generation {
                reasons.push(TimeReminderReason::AfterCompaction);
            }
            if previous.with_timezone(&previous_zone).date_naive()
                != snapshot.current_time.with_timezone(&zone).date_naive()
            {
                reasons.push(TimeReminderReason::DateChanged);
            }
            if previous_zone != zone {
                reasons.push(TimeReminderReason::TimezoneChanged);
            }
            if snapshot.current_time.signed_duration_since(previous) >= TIME_REFRESH_INTERVAL {
                reasons.push(TimeReminderReason::Refresh);
            }
        } else if snapshot.compaction_generation == 0 {
            reasons.push(TimeReminderReason::FirstRequest);
        } else {
            reasons.push(TimeReminderReason::AfterCompaction);
        }
        (!reasons.is_empty()).then_some(AgentStatusPayload::Temporal {
            current_time: snapshot.current_time,
            timezone: self.config.timezone,
            reasons,
        })
    }
}

struct BackgroundStatusModule {
    config: BackgroundStatusConfig,
}

type ObservedJob = (BackgroundExecutionSnapshot, JobActivity);

#[derive(Default)]
struct ActiveWork {
    jobs: Vec<ObservedJob>,
    delegates: Vec<DelegatedWork>,
}

fn prioritized_delegates(mut delegates: Vec<DelegatedWork>) -> Vec<DelegatedWork> {
    delegates.sort_by_key(|child| child.waiting_for.is_none());
    delegates.truncate(MAX_BACKGROUND_STATUS_EXECUTIONS);
    delegates
}

impl BackgroundStatusModule {
    fn capture(frozen: &AgentStatusEvaluationSnapshot<'_>) -> BackgroundStatusSnapshot {
        BackgroundStatusSnapshot {
            work: Arc::clone(&frozen.work),
            now: frozen.now,
            selection: frozen.surface.selection.clone(),
            restoring: frozen.surface.restoring,
        }
    }

    fn evaluate(snapshot: &BackgroundStatusSnapshot) -> Option<AgentStatusPayload> {
        let mut evidence = WorkEvidence::default();
        let mut executions = Vec::new();
        let mut omitted_count = 0;
        if snapshot.restoring {
            evidence.delegates = prioritized_delegates(snapshot.work.delegates.clone());
            omitted_count = snapshot.work.delegates.len() - evidence.delegates.len();
        }
        for (execution, activity) in &snapshot.work.jobs {
            let Some(reminder) = snapshot.reminder(execution, *activity) else {
                continue;
            };
            if executions.len() + evidence.delegates.len() >= MAX_BACKGROUND_STATUS_EXECUTIONS {
                omitted_count += 1;
                continue;
            }
            evidence.jobs.push(reminder);
            executions.push(bound_background_snapshot(execution.clone()));
        }
        (!executions.is_empty() || !evidence.delegates.is_empty()).then_some(
            AgentStatusPayload::BackgroundExecution {
                executions,
                evidence,
                omitted_count,
            },
        )
    }
}

struct BackgroundStatusSnapshot {
    now: DateTime<Utc>,
    work: Arc<ActiveWork>,
    selection: rustx_session::working_set::selection::CanonicalSelection,
    restoring: bool,
}

impl BackgroundStatusSnapshot {
    fn reminder(
        &self,
        execution: &BackgroundExecutionSnapshot,
        activity: JobActivity,
    ) -> Option<JobReminder> {
        use JobReminderReason::{LongRunning, Quiet, Restore, UnchangedProgress};
        use rustx_transcript::tools::background::BackgroundLifecycle;
        if !matches!(
            execution.state,
            BackgroundLifecycle::Starting | BackgroundLifecycle::Running
        ) {
            return None;
        }
        let mut reasons = Vec::new();
        if self.restoring {
            reasons.push(Restore);
        }
        if !activity.waiting && !activity.service && execution.state == BackgroundLifecycle::Running
        {
            let elapsed = |at: Option<DateTime<Utc>>, threshold| {
                at.is_some_and(|t| self.now.signed_duration_since(t) >= threshold)
            };
            if elapsed(activity.started_at, LONG_RUNNING) {
                reasons.push(LongRunning);
            }
            let baseline = activity
                .last_output_at
                .or_else(|| activity.started_at.filter(|_| activity.continuous_output));
            if elapsed(baseline, QUIET) {
                reasons.push(Quiet);
            }
            if elapsed(activity.last_progress_at, QUIET) {
                reasons.push(UnchangedProgress);
            }
        }
        if reasons.is_empty() {
            return None;
        }
        let job_id = execution.job_id;
        let mut repeat = 0;
        if !self.restoring
            && let Some((at, prior)) = self.selection.job_reminder(job_id)
        {
            let unchanged = prior.activity.last_progress_at == activity.last_progress_at
                && reasons.iter().all(|reason| prior.reasons.contains(reason));
            if unchanged {
                let minutes = (5_i64 << prior.repeat.min(4)).min(60);
                if self.now.signed_duration_since(*at) < ChronoDuration::minutes(minutes) {
                    return None;
                }
                repeat = prior.repeat.saturating_add(1).min(4);
            }
        }
        Some(JobReminder {
            observed_at: self.now,
            job_id,
            activity,
            reasons,
            repeat,
        })
    }
}

struct TodoStatusModule;

impl TodoStatusModule {
    fn capture(
        frozen: &AgentStatusEvaluationSnapshot<'_>,
    ) -> Option<(TodoStatusPresentation, TodoReminderReason)> {
        let presentation = frozen.todo.clone()?;
        if presentation.active_count == 0 && presentation.completed_count == 0 {
            return None;
        }
        let progress = frozen.surface.selection.todo_progress();
        let generation = frozen.surface.compaction_generation();
        let reason = if frozen.surface.restoring
            || progress.reminded.is_some_and(|prior| prior != generation)
            || (progress.reminded.is_none() && !progress.has_publication())
        {
            TodoReminderReason::Restore
        } else if progress.fresh_result {
            return None;
        } else if presentation.is_actionable() {
            (progress.messages >= TODO_STATUS_REMINDER_PROGRESS_INTERVAL)
                .then_some(TodoReminderReason::Stale)?
        } else {
            (progress.reminded.is_none() || progress.messages >= TODO_CLEANUP_INTERVAL)
                .then_some(TodoReminderReason::Cleanup)?
        };
        Some((presentation, reason))
    }

    fn evaluate(
        snapshot: Option<(TodoStatusPresentation, TodoReminderReason)>,
    ) -> Option<AgentStatusPayload> {
        let (presentation, reason) = snapshot?;
        let fingerprint = presentation.fingerprint();
        Some(AgentStatusPayload::Todo {
            presentation,
            reason,
            emission: ContributionEmission {
                key: TODO_STATUS_EMISSION_KEY.to_owned(),
                fingerprint,
            },
        })
    }
}

#[derive(Debug, Clone)]
struct TimeStatusSnapshot {
    current_time: DateTime<Utc>,
    compaction_generation: u64,
    latest_visible: Option<rustx_transcript::message::types::AgentStatusGenerationMetadata>,
}

struct AgentStatusEvaluationSnapshot<'a> {
    now: DateTime<Utc>,
    surface: &'a AgentStatusSurfaceView,
    work: Arc<ActiveWork>,
    todo: Option<TodoStatusPresentation>,
    code_mode: Option<(&'a CodeModeDirectory, &'a CodeModeDirectory)>,
}

#[derive(Debug, Clone)]
enum AgentStatusPayload {
    CodeMode(Vec<CodeModeChange>),
    Temporal {
        reasons: Vec<TimeReminderReason>,
        current_time: DateTime<Utc>,
        timezone: Option<Tz>,
    },
    BackgroundExecution {
        executions: Vec<BackgroundExecutionSnapshot>,
        evidence: WorkEvidence,
        omitted_count: usize,
    },
    Todo {
        presentation: TodoStatusPresentation,
        reason: TodoReminderReason,
        emission: ContributionEmission,
    },
}

#[derive(Debug, Clone, Copy)]
enum ModuleFailurePhase {
    Capture,
    Evaluate,
    PayloadValidation,
}

impl ModuleFailurePhase {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Capture => "capture",
            Self::Evaluate => "evaluate",
            Self::PayloadValidation => "payload_validation",
        }
    }
}

/// The attempt-owned closed Agent Status engine.
pub struct AgentStatusEngine {
    config: AgentStatusConfig,
    clock: Arc<dyn AgentStatusClock>,
    modules: Vec<Arc<dyn AgentStatusSectionProducer>>,
    quarantined: HashSet<AgentStatusModuleId>,
    #[cfg(test)]
    test_seam: Option<AgentStatusTestSeam>,
}

impl core::fmt::Debug for AgentStatusEngine {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AgentStatusEngine")
            .field("config", &self.config)
            .field(
                "semantic_order",
                &["time", "background", "todo", "code_mode"],
            )
            .field("quarantined", &self.quarantined)
            .finish_non_exhaustive()
    }
}

impl Default for AgentStatusEngine {
    fn default() -> Self {
        Self::new(AgentStatusConfig::default(), Arc::new(SystemClock))
    }
}

impl AgentStatusEngine {
    /// Constructs an attempt-owned engine from launch-scoped configuration.
    #[must_use]
    pub fn new(config: AgentStatusConfig, clock: Arc<dyn AgentStatusClock>) -> Self {
        Self {
            clock,
            modules: vec![
                Arc::new(TimeStatusModule {
                    config: config.time.clone(),
                }),
                Arc::new(BackgroundStatusModule {
                    config: config.background.clone(),
                }),
                Arc::new(TodoStatusModule),
                Arc::new(CodeModeStatusModule),
            ],
            config,
            quarantined: HashSet::new(),
            #[cfg(test)]
            test_seam: None,
        }
    }

    /// Constructs the fresh engine for a new attempt from this conversation's
    /// launch-scoped status configuration.
    ///
    /// The returned engine deliberately starts with an empty quarantine set;
    /// quarantine belongs to the attempt and must never leak into a later
    /// attempt. This explicit lifecycle operation is distinct from cloning an
    /// attempt-owned engine (which is not supported).
    #[must_use]
    pub fn for_attempt(&self) -> Self {
        let mut engine = Self::new(self.config.clone(), self.clock());
        engine.modules.clone_from(&self.modules);
        #[cfg(test)]
        let engine = {
            let mut engine = engine;
            engine.test_seam = self.test_seam.clone();
            engine
        };
        engine
    }

    /// Returns the launch-scoped configuration carried by this engine.
    #[must_use]
    pub fn config(&self) -> &AgentStatusConfig {
        &self.config
    }

    fn clock(&self) -> Arc<dyn AgentStatusClock> {
        Arc::clone(&self.clock)
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_test_seam(mut self, seam: AgentStatusTestSeam) -> Self {
        self.test_seam = Some(seam);
        self
    }

    /// Captures, evaluates, validates, and bounds one Agent Status generation.
    /// Sections are traversed in typed identity order: Time, Background, Todo,
    /// then Code Mode. The caller supplies the one immutable Pre-Status
    /// Surface view and — when this composition includes the Todo extension —
    /// the bounded Todo presentation the Todo owner already derived. Every
    /// module sees one finite opportunity set, even when both members are
    /// present.
    ///
    /// The strongest Todo value this engine can receive is
    /// [`TodoStatusPresentation`]: a finite, immutable, Todo-owned view
    /// carrying its own fingerprint. Agent Status has no access to
    /// `ConversationTodoList`, `TodoSnapshot` authority, `TodoWriter`, or
    /// canonical Todo history, so it cannot read, derive, or influence Todo
    /// state — it decides only *whether and how often* to present what Todo
    /// already decided (Issue #259).
    ///
    /// ```text
    /// ConversationTodoList::committed()      the Todo owner, at the runtime
    ///   -> TodoSnapshot::status_presentation()   capture boundary
    ///     -> Option<TodoStatusPresentation>  -> THIS engine
    /// ```
    ///
    /// `todo` is `None` for a composition without the Todo extension. The
    /// Todo module then contributes nothing, and Time and Background are
    /// unaffected — Agent Status never reconstructs a Todo fact from anything
    /// else.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn prepare_with_inputs(
        &mut self,
        opportunities: &ContributionOpportunities,
        surface: &AgentStatusSurfaceView,
        background: &ConversationBackgroundRegistry,
        todo: Option<TodoStatusPresentation>,
    ) -> Option<PreparedAgentStatus> {
        self.prepare_captured(
            opportunities,
            surface,
            ActiveWork {
                jobs: background.status_snapshot(),
                ..Default::default()
            },
            todo,
            None,
        )
        .expect("valid test contribution preparation")
    }

    fn prepare_captured(
        &mut self,
        opportunities: &ContributionOpportunities,
        surface: &AgentStatusSurfaceView,
        work: ActiveWork,
        todo: Option<TodoStatusPresentation>,
        code_mode: Option<(&CodeModeDirectory, &CodeModeDirectory)>,
    ) -> Result<Option<PreparedAgentStatus>, super::ContextAssemblyError> {
        let frozen = AgentStatusEvaluationSnapshot {
            now: self.clock.now(),
            surface,
            work: Arc::new(work),
            todo,
            code_mode,
        };
        #[cfg(test)]
        let seam = self.test_seam.clone();
        #[cfg(not(test))]
        let seam: Option<AgentStatusTestSeam> = None;
        let mut sections = Vec::new();
        self.modules.sort_by_key(|module| module.id());
        for index in 0..self.modules.len() {
            let module = &self.modules[index];
            let id = module.id();
            if !module.enabled()
                || self.quarantined.contains(&id)
                || !module.interested_in(opportunities)
            {
                continue;
            }
            let result = (|| {
                if let Some(seam) = seam.as_ref() {
                    seam.record_capture(id);
                    if seam.take_capture_failure(id) {
                        return Err(ModuleFailurePhase::Capture);
                    }
                }
                let evaluate = module.capture(&frozen)?;
                #[cfg(test)]
                if let Some(seam) = seam.as_ref() {
                    seam.run_after_capture(id);
                }
                if let Some(seam) = seam.as_ref() {
                    seam.record_evaluate(id);
                    if seam.take_evaluate_failure(id) {
                        return Err(ModuleFailurePhase::Evaluate);
                    }
                    if seam.take_payload_mismatch(id) {
                        return Err(ModuleFailurePhase::PayloadValidation);
                    }
                }
                let Some(payload) = evaluate() else {
                    return Ok(None);
                };
                validate_payload(id, payload)
            })();
            match result {
                Ok(Some(contribution)) => sections.push(contribution),
                Ok(None) => {}
                Err(ModuleFailurePhase::PayloadValidation) => {
                    return Err(super::ContextAssemblyError::InvalidProposal(format!(
                        "section {id:?} failed integrity or durable receipt acquisition"
                    )));
                }
                Err(phase) => self.quarantine(id, phase),
            }
        }
        let (status, emissions) =
            admit_sections(sections, frozen.now, surface.compaction_generation());
        Ok((!status.sections.is_empty()).then_some(PreparedAgentStatus { status, emissions }))
    }

    #[cfg(test)]
    pub(crate) fn prepare(
        &mut self,
        opportunities: &ContributionOpportunities,
        surface: &AgentStatusSurfaceView,
        background: &ConversationBackgroundRegistry,
    ) -> Option<AgentStatus> {
        self.prepare_with_inputs(opportunities, surface, background, None)
            .map(|prepared| prepared.status)
    }

    fn quarantine(&mut self, id: AgentStatusModuleId, phase: ModuleFailurePhase) {
        self.quarantined.insert(id);
        tracing::warn!(
            module = id.as_str(),
            phase = phase.as_str(),
            "Agent Status module contribution quarantined for this attempt"
        );
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PreparedAgentStatus {
    pub(crate) status: AgentStatus,
    pub(crate) emissions: Vec<ContributionEmission>,
}

pub(crate) struct StatusContextContributor {
    pub(crate) engine: std::sync::Mutex<AgentStatusEngine>,
    pub(crate) background: Arc<dyn Fn() -> Vec<ObservedJob> + Send + Sync>,
    pub(crate) delegates: Arc<dyn Fn() -> Vec<DelegatedWork> + Send + Sync>,
    pub(crate) todo: Arc<dyn Fn() -> Option<TodoStatusPresentation> + Send + Sync>,
}

impl super::ContextContributor for StatusContextContributor {
    fn requirement(&self) -> crate::context::assembly::ContributionRequirement {
        crate::context::assembly::ContributionRequirement::Optional
    }
    fn contribute<'a>(
        &'a self,
        input: &'a super::ContributorInputSnapshot,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<Vec<super::ContextProposal>, super::ContextAssemblyError>,
    > {
        Box::pin(async move {
            let mut surface = AgentStatusSurfaceView::from_snapshot(input.surface.clone());
            surface.restoring = input.restoring;
            Ok(self
                .proposal(
                    &input.opportunities,
                    &surface,
                    !input
                        .pending_direct
                        .iter()
                        .any(|name| name == crate::tools::native::TODO_TOOL_NAME),
                    input
                        .code_mode
                        .as_ref()
                        .map(|(previous, current)| (previous, current)),
                )?
                .into_iter()
                .collect())
        })
    }
}

impl StatusContextContributor {
    pub(super) fn status_expired(
        &self,
        conversation: &HistorySnapshot,
        staged: &[MessageBlock],
    ) -> bool {
        for work in staged
            .iter()
            .filter_map(MessageBlock::agent_status_metadata)
            .filter_map(|metadata| metadata.work.as_deref())
        {
            let live = (self.background)();
            if work.jobs.iter().any(|job| {
                !live.iter().any(|(entry, activity)| {
                    entry.job_id == job.job_id
                        && matches!(
                            entry.state,
                            rustx_transcript::tools::background::BackgroundLifecycle::Starting
                                | rustx_transcript::tools::background::BackgroundLifecycle::Running
                        )
                        && activity.last_progress_at == job.activity.last_progress_at
                        && (!job.reasons.contains(&JobReminderReason::Quiet)
                            || activity.last_output_at == job.activity.last_output_at)
                        && activity.waiting == job.activity.waiting
                })
            }) {
                return true;
            }
            if (!work.delegates.is_empty()
                || work
                    .jobs
                    .iter()
                    .any(|job| job.reasons.contains(&JobReminderReason::Restore)))
                && prioritized_delegates((self.delegates)()) != work.delegates
            {
                return true;
            }
        }
        let engine = self.engine.lock().expect("status engine lock");
        if !engine.config.time.enabled || engine.quarantined.contains(&AgentStatusModuleId::Time) {
            return false;
        }
        let visible = staged
            .iter()
            .filter_map(MessageBlock::agent_status_metadata)
            .find(|metadata| metadata.contains(AgentStatusModuleId::Time))
            .or_else(|| {
                let (id, _) = conversation
                    .messages
                    .latest_status(AgentStatusModuleId::Time)?;
                conversation.messages.get(id)?.agent_status_metadata()
            });
        let Some(visible) = visible else { return false };
        let zone = engine.config.time.effective_timezone();
        let now = engine.clock.now();
        now.with_timezone(&zone).date_naive()
            != visible.generated_at().with_timezone(&zone).date_naive()
            || now.signed_duration_since(visible.generated_at()) >= TIME_REFRESH_INTERVAL
    }

    pub(super) fn after_compaction(
        &self,
        opportunities: &ContributionOpportunities,
        snapshot: HistorySnapshot,
    ) -> Result<Option<super::ContextProposal>, super::ContextAssemblyError> {
        let mut surface = AgentStatusSurfaceView::from_snapshot(snapshot);
        surface.restoring = true;
        self.proposal(opportunities, &surface, true, None)
    }

    fn proposal(
        &self,
        opportunities: &ContributionOpportunities,
        surface: &AgentStatusSurfaceView,
        todo_available: bool,
        code_mode: Option<(&CodeModeDirectory, &CodeModeDirectory)>,
    ) -> Result<Option<super::ContextProposal>, super::ContextAssemblyError> {
        let mut jobs = (self.background)();
        if opportunities.post_tool_batch.is_some() && !jobs.is_empty() {
            let reported = crate::tools::native::jobs::reported_in_last_batch(&surface.selection);
            jobs.retain(|(entry, _)| !reported(entry.job_id));
        }
        let prepared = self
            .engine
            .lock()
            .expect("status engine lock")
            .prepare_captured(
                opportunities,
                surface,
                ActiveWork {
                    jobs,
                    delegates: if surface.restoring {
                        (self.delegates)()
                    } else {
                        Vec::new()
                    },
                },
                if todo_available { (self.todo)() } else { None },
                code_mode,
            )?;
        Ok(
            prepared.map(|prepared| super::ContextProposal::NativeUserMessage {
                message: super::UserMessageProposal {
                    content: vec![rustx_transcript::message::types::UserContentBlock::Text(
                        rustx_transcript::message::content::TextBlock {
                            text: render_agent_status(&prepared.status),
                        },
                    )],
                },
                metadata: rustx_transcript::message::types::ContextKind::AgentStatus(
                    prepared.status.generation_metadata(),
                ),
                presentation: Some(
                    rustx_model::context::contribution::ContributionPresentation::AgentStatus(
                        prepared.status,
                    ),
                ),
                emissions: prepared.emissions,
            }),
        )
    }
}

fn validate_payload(
    id: AgentStatusModuleId,
    payload: AgentStatusPayload,
) -> Result<Option<AgentStatusContribution>, ModuleFailurePhase> {
    match (id, payload) {
        (
            AgentStatusModuleId::Time,
            AgentStatusPayload::Temporal {
                current_time,
                reasons,
                timezone,
            },
        ) => Ok(Some(AgentStatusContribution {
            section: AgentStatusSection {
                id: rustx_transcript::context::status::AgentStatusSectionId::new(status_module_section_id(id)),
                data: rustx_transcript::context::status::AgentStatusSectionData::Temporal {
                    current_time,
                    reasons,
                    timezone,
                },
            },
            emission: None,
        })),
        (
            AgentStatusModuleId::Background,
            AgentStatusPayload::BackgroundExecution {
                executions,
                evidence,
                omitted_count,
            },
        ) if !executions.is_empty() || !evidence.delegates.is_empty() => {
            Ok(Some(AgentStatusContribution {
                section: AgentStatusSection {
                    id: rustx_transcript::context::status::AgentStatusSectionId::new(status_module_section_id(id)),
                    data: rustx_transcript::context::status::AgentStatusSectionData::BackgroundExecution {
                        executions,
                        evidence,
                        omitted_count,
                    },
                },
                emission: None,
            }))
        }
        (AgentStatusModuleId::Background, AgentStatusPayload::BackgroundExecution { .. }) => {
            Ok(None)
        }
        (
            AgentStatusModuleId::Todo,
            AgentStatusPayload::Todo {
                presentation,
                reason,
                emission,
            },
        ) if (presentation.active_count > 0 || presentation.completed_count > 0)
            && emission.key == TODO_STATUS_EMISSION_KEY
            && !emission.fingerprint.is_empty() =>
        {
            Ok(Some(AgentStatusContribution {
                section: AgentStatusSection {
                    id: rustx_transcript::context::status::AgentStatusSectionId::new(status_module_section_id(id)),
                    data: rustx_transcript::context::status::AgentStatusSectionData::Todo {
                        presentation,
                        reason,
                    },
                },
                emission: Some(emission),
            }))
        }
        (AgentStatusModuleId::CodeMode, AgentStatusPayload::CodeMode(changes))
            if !changes.is_empty() =>
        {
            Ok(Some(AgentStatusContribution {
                section: AgentStatusSection {
                    id: rustx_transcript::context::status::AgentStatusSectionId::new(rustx_transcript::context::status::AgentStatusSectionId::CODE_MODE),
                    data: rustx_transcript::context::status::AgentStatusSectionData::CodeMode { changes },
                },
                emission: None,
            }))
        }
        _ => Err(ModuleFailurePhase::PayloadValidation),
    }
}

fn fit_code_mode(
    accepted: &[AgentStatusSection],
    changes: &mut Vec<CodeModeChange>,
) -> Option<ContributionEmission> {
    let mut available = GLOBAL_AGENT_STATUS_BYTE_CAP
        .saturating_sub(render_sections(accepted).len())
        .saturating_sub(if accepted.is_empty() { 0 } else { 2 })
        .saturating_sub(rustx_transcript::context::status::directory_heading(changes).len());
    let mut digest = Sha256::new();
    let mut admitted = 0;
    for change in changes.iter() {
        let line = format!("\n{change}");
        if line.len() > available {
            break;
        }
        available -= line.len();
        digest.update(line);
        admitted += 1;
    }
    changes.truncate(admitted);
    (!changes.is_empty()).then(|| ContributionEmission {
        key: rustx_transcript::context::status::AgentStatusSectionId::CODE_MODE.to_owned(),
        fingerprint: format!("{:x}", digest.finalize()),
    })
}

fn admit_sections(
    sections: Vec<AgentStatusContribution>,
    generated_at: DateTime<Utc>,
    compaction_generation: u64,
) -> (AgentStatus, Vec<ContributionEmission>) {
    let mut accepted = Vec::new();
    let mut emissions = Vec::new();
    for mut contribution in sections {
        if let rustx_transcript::context::status::AgentStatusSectionData::CodeMode { changes } =
            &mut contribution.section.data
        {
            contribution.emission = fit_code_mode(&accepted, changes);
            if changes.is_empty() {
                continue;
            }
        }
        let mut candidate = accepted.clone();
        candidate.push(contribution.section.clone());
        if render_sections(&candidate).len() <= GLOBAL_AGENT_STATUS_BYTE_CAP {
            accepted.push(contribution.section);
            if let Some(emission) = contribution.emission {
                emissions.push(emission);
            }
        }
    }
    let status = AgentStatus {
        compaction_generation,
        generated_at,
        sections: accepted,
    };
    let rendered = render_sections(&status.sections);
    assert!(
        rendered.len() <= GLOBAL_AGENT_STATUS_BYTE_CAP,
        "Agent Status renderer exceeded its global UTF-8 byte cap"
    );
    (status, emissions)
}

struct AgentStatusContribution {
    section: AgentStatusSection,
    emission: Option<ContributionEmission>,
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct AgentStatusTestSeam {
    state: Arc<AgentStatusTestState>,
}

#[cfg(not(test))]
struct AgentStatusTestSeam;

#[cfg(not(test))]
#[allow(clippy::unused_self)]
impl AgentStatusTestSeam {
    fn record_capture(&self, _module: AgentStatusModuleId) {}

    fn take_capture_failure(&self, _module: AgentStatusModuleId) -> bool {
        false
    }

    fn record_evaluate(&self, _module: AgentStatusModuleId) {}

    fn take_evaluate_failure(&self, _module: AgentStatusModuleId) -> bool {
        false
    }

    fn take_payload_mismatch(&self, _module: AgentStatusModuleId) -> bool {
        false
    }
}

#[cfg(test)]
type AfterCaptureHook = Arc<dyn Fn(AgentStatusModuleId) + Send + Sync>;

#[cfg(test)]
struct AgentStatusTestState {
    capture_time: std::sync::atomic::AtomicUsize,
    capture_background: std::sync::atomic::AtomicUsize,
    capture_todo: std::sync::atomic::AtomicUsize,
    capture_code_mode: std::sync::atomic::AtomicUsize,
    evaluate_time: std::sync::atomic::AtomicUsize,
    evaluate_background: std::sync::atomic::AtomicUsize,
    evaluate_todo: std::sync::atomic::AtomicUsize,
    evaluate_code_mode: std::sync::atomic::AtomicUsize,
    capture_failure: std::sync::Mutex<Option<AgentStatusModuleId>>,
    evaluate_failure: std::sync::Mutex<Option<AgentStatusModuleId>>,
    payload_mismatch: std::sync::Mutex<Option<AgentStatusModuleId>>,
    after_capture: std::sync::Mutex<Option<AfterCaptureHook>>,
}

#[cfg(test)]
impl AgentStatusTestSeam {
    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new(AgentStatusTestState {
                capture_time: std::sync::atomic::AtomicUsize::new(0),
                capture_background: std::sync::atomic::AtomicUsize::new(0),
                capture_todo: std::sync::atomic::AtomicUsize::new(0),
                capture_code_mode: std::sync::atomic::AtomicUsize::new(0),
                evaluate_time: std::sync::atomic::AtomicUsize::new(0),
                evaluate_background: std::sync::atomic::AtomicUsize::new(0),
                evaluate_todo: std::sync::atomic::AtomicUsize::new(0),
                evaluate_code_mode: std::sync::atomic::AtomicUsize::new(0),
                capture_failure: std::sync::Mutex::new(None),
                evaluate_failure: std::sync::Mutex::new(None),
                payload_mismatch: std::sync::Mutex::new(None),
                after_capture: std::sync::Mutex::new(None),
            }),
        }
    }

    pub(crate) fn fail_capture_once(&self, module: AgentStatusModuleId) {
        *self
            .state
            .capture_failure
            .lock()
            .expect("capture failure lock") = Some(module);
    }

    pub(crate) fn fail_evaluate_once(&self, module: AgentStatusModuleId) {
        *self
            .state
            .evaluate_failure
            .lock()
            .expect("evaluate failure lock") = Some(module);
    }

    pub(crate) fn mismatch_once(&self, module: AgentStatusModuleId) {
        *self
            .state
            .payload_mismatch
            .lock()
            .expect("payload mismatch lock") = Some(module);
    }

    pub(crate) fn after_capture(
        &self,
        callback: impl Fn(AgentStatusModuleId) + Send + Sync + 'static,
    ) {
        *self.state.after_capture.lock().expect("after capture lock") = Some(Arc::new(callback));
    }

    pub(crate) fn capture_count(&self, module: AgentStatusModuleId) -> usize {
        use std::sync::atomic::Ordering;
        match module {
            AgentStatusModuleId::Time => self.state.capture_time.load(Ordering::SeqCst),
            AgentStatusModuleId::Background => self.state.capture_background.load(Ordering::SeqCst),
            AgentStatusModuleId::Todo => self.state.capture_todo.load(Ordering::SeqCst),
            AgentStatusModuleId::CodeMode => self.state.capture_code_mode.load(Ordering::SeqCst),
        }
    }

    pub(crate) fn evaluate_count(&self, module: AgentStatusModuleId) -> usize {
        use std::sync::atomic::Ordering;
        match module {
            AgentStatusModuleId::Time => self.state.evaluate_time.load(Ordering::SeqCst),
            AgentStatusModuleId::Background => {
                self.state.evaluate_background.load(Ordering::SeqCst)
            }
            AgentStatusModuleId::Todo => self.state.evaluate_todo.load(Ordering::SeqCst),
            AgentStatusModuleId::CodeMode => self.state.evaluate_code_mode.load(Ordering::SeqCst),
        }
    }

    fn record_capture(&self, module: AgentStatusModuleId) {
        use std::sync::atomic::Ordering;
        match module {
            AgentStatusModuleId::Time => {
                self.state.capture_time.fetch_add(1, Ordering::SeqCst);
            }
            AgentStatusModuleId::Background => {
                self.state.capture_background.fetch_add(1, Ordering::SeqCst);
            }
            AgentStatusModuleId::Todo => {
                self.state.capture_todo.fetch_add(1, Ordering::SeqCst);
            }
            AgentStatusModuleId::CodeMode => {
                self.state.capture_code_mode.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    fn record_evaluate(&self, module: AgentStatusModuleId) {
        use std::sync::atomic::Ordering;
        match module {
            AgentStatusModuleId::Time => {
                self.state.evaluate_time.fetch_add(1, Ordering::SeqCst);
            }
            AgentStatusModuleId::Background => {
                self.state
                    .evaluate_background
                    .fetch_add(1, Ordering::SeqCst);
            }
            AgentStatusModuleId::Todo => {
                self.state.evaluate_todo.fetch_add(1, Ordering::SeqCst);
            }
            AgentStatusModuleId::CodeMode => {
                self.state.evaluate_code_mode.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    fn take_capture_failure(&self, module: AgentStatusModuleId) -> bool {
        let mut failure = self
            .state
            .capture_failure
            .lock()
            .expect("capture failure lock");
        if *failure == Some(module) {
            *failure = None;
            true
        } else {
            false
        }
    }

    fn take_evaluate_failure(&self, module: AgentStatusModuleId) -> bool {
        let mut failure = self
            .state
            .evaluate_failure
            .lock()
            .expect("evaluate failure lock");
        if *failure == Some(module) {
            *failure = None;
            true
        } else {
            false
        }
    }

    fn take_payload_mismatch(&self, module: AgentStatusModuleId) -> bool {
        let mut mismatch = self
            .state
            .payload_mismatch
            .lock()
            .expect("payload mismatch lock");
        if *mismatch == Some(module) {
            *mismatch = None;
            true
        } else {
            false
        }
    }

    fn run_after_capture(&self, module: AgentStatusModuleId) {
        if let Some(callback) = self
            .state
            .after_capture
            .lock()
            .expect("after capture lock")
            .as_ref()
        {
            callback(module);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustx_session::Session;
    use rustx_session::working_set::WorkingSet;

    use crate::runtime::identity::{ToolCallId, ToolExecutionId, ToolId};
    use rustx_transcript::message::content::TextBlock;
    use rustx_transcript::message::types::{
        ContextKind, InboundKind, ToolMessageBlock, UserContentBlock, UserMessageBlock, UserSource,
    };
    use rustx_transcript::tools::background::BackgroundLifecycle;
    use rustx_transcript::tools::types::{ToolExecutionResult, ToolExecutionStatus};
    use {
        crate::tools::todo::{ConversationTodoList, TodoWriter},
        rustx_transcript::tools::todo::{TODO_TOOL_ID, TodoEffect, TodoSnapshot, TodoTask},
    };

    fn opportunity() -> ContributionOpportunities {
        ContributionOpportunities {
            fresh_inbound: Some(FreshInboundOpportunity {
                target_message_id: MessageId::new("inbound"),
            }),
            post_tool_batch: None,
        }
    }

    #[test]
    fn code_mode_delivers_net_changes_at_each_eligible_opportunity() {
        let mut previous = CodeModeDirectory {
            namespaces: [
                ("docs".into(), "Pending connection".into()),
                ("old".into(), "Old".into()),
            ]
            .into(),
            tools: ["before".into()].into(),
            omitted: false,
            ..Default::default()
        };
        let current = CodeModeDirectory {
            namespaces: [
                ("docs".into(), "Search".into()),
                ("jobs".into(), "Run".into()),
            ]
            .into(),
            tools: ["after".into()].into(),
            omitted: true,
            ..Default::default()
        };
        let mut engine = engine(AgentStatusConfig::default());
        let mut prepare = |opportunities: &ContributionOpportunities,
                           previous: &CodeModeDirectory| {
            engine
                .prepare_captured(
                    opportunities,
                    &empty_surface(),
                    ActiveWork::default(),
                    None,
                    Some((previous, &current)),
                )
                .unwrap()
        };
        let continuation = prepare(&ContributionOpportunities::default(), &previous).unwrap();
        assert_eq!(continuation.emissions.len(), 0);
        assert_eq!(
            continuation.status.generation_metadata().modules(),
            &[AgentStatusModuleId::Time]
        );
        let fresh = prepare(&opportunity(), &previous).unwrap();
        let mut retry = prepare(&post_tool_opportunity(), &previous).unwrap();
        assert_eq!(fresh.emissions, retry.emissions);
        assert_eq!(retry.emissions.len(), 1);
        assert_eq!(retry.emissions[0].key, "code_mode");
        retry.status.sections.remove(0);
        let rendered = render_agent_status(&retry.status);
        assert_eq!(
            rendered,
            "<system-reminder>\nCode Mode\n- Removed namespace old\n- Removed script tool before\n- Updated namespace docs — Search\n- Added namespace jobs — Run\n- Added script tool after\n- Directory shortened. Use tool_search for the current view.\n</system-reminder>"
        );
        retry.status.apply_code_mode(&mut previous);
        assert_eq!(previous, current);
        let unchanged = prepare(&post_tool_opportunity(), &previous).unwrap();
        assert_eq!(unchanged.emissions.len(), 0);

        let mut mixed = fresh.status;
        let mut metadata = mixed.generation_metadata();
        let mut content = vec![UserContentBlock::Text(TextBlock {
            text: render_agent_status(&mixed),
        })];
        assert!(rustx_transcript::context::status::strip_code_mode(
            &mut content,
            &mut metadata
        ));
        mixed.strip_code_mode();
        assert_eq!(metadata, mixed.generation_metadata());
        assert_eq!(
            content,
            vec![UserContentBlock::Text(TextBlock {
                text: render_agent_status(&mixed)
            })]
        );
        assert!(!rustx_transcript::context::status::strip_code_mode(
            &mut [UserContentBlock::Text(TextBlock { text: rendered })],
            &mut retry.status.generation_metadata()
        ));
    }

    #[test]
    fn unchanged_namespace_summary_retries_only_a_withheld_contract_change() {
        let mut before = CodeModeDirectory::default();
        before
            .namespaces
            .insert("mcp__docs".into(), "Search".into());
        before.contracts.insert("mcp__docs".into(), "old".into());
        let mut current = before.clone();
        current.contracts.insert("mcp__docs".into(), "new".into());
        let mut engine = engine(AgentStatusConfig::default());
        let mut prepare = |last: &CodeModeDirectory| {
            engine
                .prepare_captured(
                    &post_tool_opportunity(),
                    &empty_surface(),
                    ActiveWork::default(),
                    None,
                    Some((last, &current)),
                )
                .unwrap()
                .unwrap()
        };
        let mut withheld = prepare(&before);
        withheld.status.strip_code_mode();
        withheld.status.apply_code_mode(&mut before);
        let update = prepare(&before);
        assert_eq!(update.emissions.len(), 1);
        let text = render_agent_status(&update.status);
        assert_eq!(text.matches("Updated namespace mcp__docs").count(), 1);
        update.status.apply_code_mode(&mut before);
        assert_eq!(before, current);
        assert_eq!(prepare(&before).emissions.len(), 0);
    }

    #[test]
    fn code_mode_recomputes_outstanding_edits_after_partial_delivery() {
        let mut engine = engine(AgentStatusConfig::default());
        let mut previous = CodeModeDirectory::default();
        let mut current = CodeModeDirectory::default();
        for i in 0..26 {
            current
                .namespaces
                .insert(format!("tools{i:02}"), "😀".repeat(64));
        }
        let mut prepare = |previous: &CodeModeDirectory, current: &CodeModeDirectory| {
            engine
                .prepare_captured(
                    &opportunity(),
                    &empty_surface(),
                    ActiveWork::default(),
                    None,
                    Some((previous, current)),
                )
                .unwrap()
                .unwrap()
        };
        let first = prepare(&previous, &current);
        assert!(render_agent_status(&first.status).len() <= GLOBAL_AGENT_STATUS_BYTE_CAP);
        first.status.apply_code_mode(&mut previous);
        assert!(!previous.namespaces.is_empty());
        assert!(previous.namespaces.len() < current.namespaces.len());
        current.namespaces.remove("tools25");
        let second = prepare(&previous, &current);
        assert_ne!(first.emissions, second.emissions);
        let rendered = render_agent_status(&second.status);
        assert!(!rendered.contains("tools00"));
        assert!(!rendered.contains("tools25"));
        second.status.apply_code_mode(&mut previous);
        assert_eq!(previous, current);
    }

    #[test]
    fn section_contract_captures_once_and_evaluates_owned_input() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct TestSection {
            captures: Arc<AtomicUsize>,
            evaluations: Arc<AtomicUsize>,
        }

        impl AgentStatusSectionProducer for TestSection {
            fn id(&self) -> AgentStatusModuleId {
                AgentStatusModuleId::Time
            }
            fn enabled(&self) -> bool {
                true
            }
            fn interested_in(&self, opportunities: &ContributionOpportunities) -> bool {
                !opportunities.is_empty()
            }
            fn capture(
                &self,
                frozen: &AgentStatusEvaluationSnapshot<'_>,
            ) -> Result<CapturedStatusSection, ModuleFailurePhase> {
                self.captures.fetch_add(1, Ordering::SeqCst);
                let current_time = frozen.now;
                let evaluations = Arc::clone(&self.evaluations);
                Ok(Box::new(move || {
                    evaluations.fetch_add(1, Ordering::SeqCst);
                    Some(AgentStatusPayload::Temporal {
                        reasons: vec![TimeReminderReason::FirstRequest],
                        current_time,
                        timezone: None,
                    })
                }))
            }
        }

        let captures = Arc::new(AtomicUsize::new(0));
        let evaluations = Arc::new(AtomicUsize::new(0));
        let mut engine = engine(AgentStatusConfig::default());
        engine.modules = vec![Arc::new(TestSection {
            captures: Arc::clone(&captures),
            evaluations: Arc::clone(&evaluations),
        })];
        let status = engine
            .prepare(
                &combined_opportunity(),
                &empty_surface(),
                &empty_background().1,
            )
            .expect("test section accepted by normal aggregator");
        assert_eq!(captures.load(Ordering::SeqCst), 1);
        assert_eq!(evaluations.load(Ordering::SeqCst), 1);
        assert_eq!(status.sections.len(), 1);
        assert!(matches!(
            status.sections[0].data,
            rustx_transcript::context::status::AgentStatusSectionData::Temporal { current_time, .. }
                if current_time == status.generated_at
        ));
    }

    /// Issue #259 blocker 2: the strongest Todo value Agent Status can
    /// receive is the bounded immutable presentation.
    ///
    /// The proof is the *type*, not a behaviour. Binding the engine's one
    /// production entry point to an explicit function-pointer signature makes
    /// the Todo parameter a compile-time obligation: widening it back to
    /// `&ConversationTodoList`, `&TodoSnapshot`, `&TodoWriter`, or anything
    /// else carrying list authority stops compiling here, so the ownership
    /// boundary cannot regress silently.
    ///
    /// A presentation carries no authority at all: it is an owned value with
    /// no handle back to the list, no writer, no batch, no canonical history,
    /// and its fingerprint is computed by the Todo owner rather than by any
    /// consumer. Agent Status is therefore left with exactly its own
    /// question — whether and how often to show it.
    #[test]
    fn ext259_agent_status_receives_only_the_bounded_todo_presentation() {
        // The explicit signature is the whole point of the binding, so the
        // complexity lint does not apply: factoring it into an alias would
        // hide the obligation this test exists to state.
        #[allow(clippy::type_complexity)]
        let production_entry_point: fn(
            &mut AgentStatusEngine,
            &ContributionOpportunities,
            &AgentStatusSurfaceView,
            &ConversationBackgroundRegistry,
            Option<TodoStatusPresentation>,
        ) -> Option<PreparedAgentStatus> = AgentStatusEngine::prepare_with_inputs;
        let _ = production_entry_point;
    }

    fn empty_surface() -> AgentStatusSurfaceView {
        empty_surface_at(rustx_session::working_set::SurfaceRevision::INITIAL)
    }

    fn empty_surface_at(
        revision: rustx_session::working_set::SurfaceRevision,
    ) -> AgentStatusSurfaceView {
        empty_surface_at_with_compaction(revision, 0)
    }

    fn empty_surface_at_with_compaction(
        revision: rustx_session::working_set::SurfaceRevision,
        compaction_generation: u64,
    ) -> AgentStatusSurfaceView {
        AgentStatusSurfaceView::for_test(revision, compaction_generation, &[], &[])
            .expect("valid empty test Surface")
    }

    fn plain_surface_message(id: &str) -> SurfaceMessageView {
        SurfaceMessageView {
            id: MessageId::new(id),
            message: MessageBlock::User(UserMessageBlock {
                id: MessageId::new(id),
                content: vec![UserContentBlock::Text(TextBlock {
                    text: id.to_owned(),
                })],
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            }),
        }
    }

    fn status_surface_message(
        id: &str,
        generated_at: DateTime<Utc>,
        modules: &[AgentStatusModuleId],
        rendered_text: &str,
    ) -> SurfaceMessageView {
        let message_id = MessageId::new(id);
        SurfaceMessageView {
            id: message_id.clone(),
            message: MessageBlock::User(UserMessageBlock {
                id: message_id,
                content: vec![UserContentBlock::Text(TextBlock {
                    text: rendered_text.to_owned(),
                })],
                source: UserSource::Runtime,
                kind: InboundKind::Context(ContextKind::AgentStatus(
                    AgentStatusGenerationMetadata::new(generated_at, modules.to_vec())
                        .expect("valid test Agent Status metadata"),
                )),
                timestamp: None,
            }),
        }
    }

    fn surface(messages: &[SurfaceMessageView]) -> AgentStatusSurfaceView {
        let ids = messages
            .iter()
            .map(|message| message.id.clone())
            .collect::<Vec<_>>();
        AgentStatusSurfaceView::for_test(
            rustx_session::working_set::SurfaceRevision::new(ids.len() as u64),
            0,
            &ids,
            messages,
        )
        .expect("valid test Surface")
    }

    fn background_snapshot(index: usize, detail: &str) -> BackgroundExecutionSnapshot {
        BackgroundExecutionSnapshot {
            job_id: crate::runtime::identity::JobId::new(1000 + index as u64).unwrap(),
            bash: None,
            execution_id: ToolExecutionId::new(format!(
                "exec_00000000-0000-7000-8000-{index:012x}"
            )),
            tool_id: std::sync::Arc::new(ToolId::new("tool-bash")),
            tool_name: "bash".into(),
            state: BackgroundLifecycle::Running,
            progress: Some(ToolProgress {
                message: Some(detail.to_owned()),
                completed: Some(1.0),
                total: Some(2.0),
            }),
            result: None,
        }
    }

    fn todo_result(snapshot: &TodoSnapshot) -> MessageBlock {
        MessageBlock::Tool(ToolMessageBlock {
            occurrence: rustx_transcript::message::types::ToolCallOccurrenceRef::new(
                crate::runtime::identity::MessageId::new("assistant"),
                rustx_transcript::message::types::ContentBlockIndex::new(0),
            ),
            id: MessageId::new("todo-status-result"),
            tool_call_id: ToolCallId::new("todo-status-call"),
            tool_id: ToolId::new(TODO_TOOL_ID),
            result: ToolExecutionResult {
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Success,
                todo_effects: vec![TodoEffect {
                    child: None,
                    snapshot: snapshot.clone().into(),
                }],
                content: Vec::new(),
                duration_ms: 0,
                exit_code: None,
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            }
            .into(),
        })
    }

    fn todo_list_with(build: impl FnOnce(&TodoWriter)) -> ConversationTodoList {
        let list = ConversationTodoList::new(crate::runtime::identity::ConversationId::new(
            "conv_ab6090bc-32c7-79da-847b-e2ea6a3b00e6",
        ));
        let batch = list.open_batch().expect("Todo batch opens");
        let writer = batch.test_writer();
        build(&writer);
        let snapshot = list.snapshot();
        batch.settle(&[todo_result(&snapshot)]);
        list
    }

    fn todo_only_config() -> AgentStatusConfig {
        AgentStatusConfig {
            time: TimeStatusConfig {
                enabled: false,
                timezone: None,
            },
            background: BackgroundStatusConfig { enabled: false },
        }
    }

    fn post_tool_opportunity() -> ContributionOpportunities {
        ContributionOpportunities {
            fresh_inbound: None,
            post_tool_batch: Some(PostToolBatchOpportunity {}),
        }
    }

    fn combined_opportunity() -> ContributionOpportunities {
        ContributionOpportunities {
            fresh_inbound: Some(FreshInboundOpportunity {
                target_message_id: MessageId::new("inbound"),
            }),
            post_tool_batch: Some(PostToolBatchOpportunity {}),
        }
    }

    #[derive(Debug)]
    struct FixedClock(DateTime<Utc>);

    impl AgentStatusClock for FixedClock {
        fn now(&self) -> DateTime<Utc> {
            self.0
        }
    }

    #[derive(Clone)]
    struct MutableClock(Arc<std::sync::Mutex<DateTime<Utc>>>);

    impl AgentStatusClock for MutableClock {
        fn now(&self) -> DateTime<Utc> {
            *self.0.lock().expect("mutable clock lock")
        }
    }

    #[derive(Clone)]
    struct CountingClock {
        now: DateTime<Utc>,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl AgentStatusClock for CountingClock {
        fn now(&self) -> DateTime<Utc> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.now
        }
    }

    fn engine(config: AgentStatusConfig) -> AgentStatusEngine {
        AgentStatusEngine::new(
            config,
            Arc::new(FixedClock(
                DateTime::from_timestamp(1_754_000_001, 0).expect("timestamp"),
            )),
        )
    }

    fn empty_background() -> (
        crate::scripted_suites::common::ToolRuntimeFixture,
        ConversationBackgroundRegistry,
    ) {
        let fixture = crate::scripted_suites::common::tool_runtime(
            "conv_56b655f2-8ebd-7134-9170-777ae2817ac0",
        );
        let registry = fixture.background().clone();
        (fixture, registry)
    }

    #[test]
    fn default_engine_delivers_time_before_background() {
        let (_fixture, registry) = empty_background();
        let surface = empty_surface();
        let mut engine = engine(AgentStatusConfig::default());
        let status = engine
            .prepare(&opportunity(), &surface, &registry)
            .expect("time status");
        assert_eq!(status.sections.len(), 1);
        assert_eq!(status.sections[0].id.as_str(), "temporal");
    }

    #[test]
    fn time_disabled_produces_no_time_contribution() {
        let (_fixture, registry) = empty_background();
        let surface = empty_surface();
        let mut engine = engine(AgentStatusConfig {
            time: TimeStatusConfig {
                enabled: false,
                timezone: None,
            },
            background: BackgroundStatusConfig::default(),
        });
        assert!(
            engine
                .prepare(&opportunity(), &surface, &registry)
                .is_none()
        );
    }

    #[test]
    fn background_disabled_keeps_time_without_background_contribution() {
        let (_fixture, registry) = empty_background();
        let surface = empty_surface();
        let mut engine = engine(AgentStatusConfig {
            time: TimeStatusConfig::default(),
            background: BackgroundStatusConfig { enabled: false },
        });
        let status = engine
            .prepare(&opportunity(), &surface, &registry)
            .expect("time status");
        assert_eq!(status.sections.len(), 1);
        assert_eq!(status.sections[0].id.as_str(), "temporal");
    }

    #[test]
    fn disabled_modules_produce_no_generation() {
        let (_fixture, registry) = empty_background();
        let surface = empty_surface();
        let mut engine = engine(AgentStatusConfig {
            time: TimeStatusConfig {
                enabled: false,
                timezone: None,
            },
            background: BackgroundStatusConfig { enabled: false },
        });
        assert!(
            engine
                .prepare(&opportunity(), &surface, &registry)
                .is_none()
        );
    }

    #[test]
    fn capture_and_evaluate_counts_are_once_per_generation() {
        let seam = AgentStatusTestSeam::new();
        let mut engine = engine(AgentStatusConfig::default()).with_test_seam(seam.clone());
        let (_fixture, registry) = empty_background();
        let surface = empty_surface();
        let _ = engine.prepare(&opportunity(), &surface, &registry);
        assert_eq!(seam.capture_count(AgentStatusModuleId::Time), 1);
        assert_eq!(seam.evaluate_count(AgentStatusModuleId::Time), 1);
        assert_eq!(seam.capture_count(AgentStatusModuleId::Background), 1);
        assert_eq!(seam.evaluate_count(AgentStatusModuleId::Background), 1);
    }

    #[test]
    fn module_matching_both_opportunities_captures_and_evaluates_once() {
        let seam = AgentStatusTestSeam::new();
        let mut engine = engine(todo_only_config()).with_test_seam(seam.clone());
        let (_fixture, registry) = empty_background();
        let todos = todo_list_with(|writer| {
            writer.replace_direct(vec![TodoTask {
                content: "One combined opportunity".to_owned(),
                status: TodoStatus::Pending,
            }]);
        });
        let prepared = engine
            .prepare_with_inputs(
                &combined_opportunity(),
                &empty_surface(),
                &registry,
                Some(todos.committed().status_presentation()),
            )
            .expect("the actionable Todo contribution");

        assert_eq!(prepared.status.sections.len(), 1);
        assert_eq!(seam.capture_count(AgentStatusModuleId::Todo), 1);
        assert_eq!(seam.evaluate_count(AgentStatusModuleId::Todo), 1);
    }

    #[test]
    fn failures_quarantine_one_module_and_fresh_attempt_retries_it() {
        let seam = AgentStatusTestSeam::new();
        seam.fail_capture_once(AgentStatusModuleId::Time);
        let (_fixture, registry) = empty_background();
        let surface = empty_surface();
        let template = engine(AgentStatusConfig::default()).with_test_seam(seam.clone());
        let mut first = template.for_attempt();
        assert!(
            first.prepare(&opportunity(), &surface, &registry).is_none(),
            "a failed Time module leaves no useful status when Background is empty"
        );
        assert_eq!(seam.capture_count(AgentStatusModuleId::Time), 1);
        let _ = first.prepare(&opportunity(), &surface, &registry);
        assert_eq!(seam.capture_count(AgentStatusModuleId::Time), 1);

        let mut second = template.for_attempt();
        let status = second
            .prepare(&opportunity(), &surface, &registry)
            .expect("retry");
        assert_eq!(status.sections[0].id.as_str(), "temporal");
        assert_eq!(seam.capture_count(AgentStatusModuleId::Time), 2);
    }

    #[test]
    fn optional_evaluation_failure_is_isolated_but_payload_integrity_fails() {
        let seam = AgentStatusTestSeam::new();
        seam.fail_evaluate_once(AgentStatusModuleId::Time);
        let mut failure_engine = engine(AgentStatusConfig::default()).with_test_seam(seam.clone());
        let (_fixture, registry) = empty_background();
        let surface = empty_surface();
        assert!(
            failure_engine
                .prepare(&opportunity(), &surface, &registry)
                .is_none()
        );
        assert_eq!(seam.capture_count(AgentStatusModuleId::Time), 1);
        assert_eq!(seam.evaluate_count(AgentStatusModuleId::Time), 1);

        let seam = AgentStatusTestSeam::new();
        seam.mismatch_once(AgentStatusModuleId::Time);
        let mut engine = engine(AgentStatusConfig::default()).with_test_seam(seam);
        assert!(
            engine
                .prepare_captured(
                    &opportunity(),
                    &surface,
                    ActiveWork {
                        jobs: registry.status_snapshot(),
                        ..Default::default()
                    },
                    None,
                    None,
                )
                .is_err()
        );
    }

    #[test]
    fn evaluation_uses_frozen_snapshot() {
        let fixed = DateTime::from_timestamp(1_754_000_001, 0).expect("timestamp");
        let later = DateTime::from_timestamp(1_854_000_001, 0).expect("timestamp");
        let clock = Arc::new(std::sync::Mutex::new(fixed));
        let seam = AgentStatusTestSeam::new();
        let clock_after_capture = Arc::clone(&clock);
        seam.after_capture(move |module| {
            if module == AgentStatusModuleId::Time {
                *clock_after_capture.lock().expect("mutable clock lock") = later;
            }
        });
        let mut engine =
            AgentStatusEngine::new(AgentStatusConfig::default(), Arc::new(MutableClock(clock)))
                .with_test_seam(seam);
        let (_fixture, registry) = empty_background();
        let surface = empty_surface();
        let status = engine
            .prepare(&opportunity(), &surface, &registry)
            .expect("status");
        assert!(matches!(
            status.sections.first().map(|section| &section.data),
            Some(rustx_transcript::context::status::AgentStatusSectionData::Temporal { current_time, .. }) if *current_time == fixed
        ));
    }

    #[test]
    fn live_surface_mutation_after_freeze_cannot_change_the_generation() {
        let now = DateTime::from_timestamp(1_754_000_001, 0).expect("timestamp");
        let mut live = WorkingSet::from_messages([plain_surface_message("inbound").message])
            .expect("conversation");
        let frozen = live.snapshot();
        let surface = AgentStatusSurfaceView::from_snapshot(frozen);
        assert!(!surface.contains_status(AgentStatusModuleId::Time));

        live.commit(
            status_surface_message(
                "mutated-live-status",
                now - ChronoDuration::seconds(1),
                &[AgentStatusModuleId::Time],
                "renderer text is not consulted",
            )
            .message,
        )
        .expect("mutate live Surface after the freeze");

        let (_fixture, registry) = empty_background();
        let mut engine = AgentStatusEngine::new(
            AgentStatusConfig {
                time: TimeStatusConfig {
                    enabled: true,
                    timezone: None,
                },
                background: BackgroundStatusConfig { enabled: false },
            },
            Arc::new(FixedClock(now)),
        );
        let status = engine
            .prepare(&opportunity(), &surface, &registry)
            .expect("the frozen Surface has no visible Time contribution");
        assert!(status.sections.iter().any(|section| {
            section.id.as_str() == rustx_transcript::context::status::AgentStatusSectionId::TEMPORAL
        }));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_background_mutation_after_capture_cannot_change_the_generation() {
        let fixture = crate::scripted_suites::common::tool_runtime(
            "conv_8e913d84-63e3-715a-ba7e-87c474308c20",
        );
        let invocation = rustx_transcript::tools::types::ToolInvocation {
            id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                call_id: crate::runtime::identity::ToolCallId::new("call-freeze"),
            },
            tool_id: crate::runtime::identity::ToolId::new("tool-background"),
            tool_name: "background".into(),
            mode: rustx_transcript::tools::types::ToolInvocationMode::Background,
            arguments: serde_json::json!({}),
        };
        let (tool, release) = crate::scripted_suites::support::fake::FakeTool::parking(
            crate::scripted_suites::common::tool_policies(
                "background",
                "tool-background",
                rustx_transcript::tools::types::ToolExecutionPolicy::BackgroundOnly,
            ),
            crate::scripted_suites::support::fake::success_result("done"),
        );
        let mut started = tool.started();
        let executor: Arc<dyn crate::tools::executor::ToolExecutor> = Arc::new(tool);
        let prepared = fixture
            .background()
            .prepare_dispatch(
                &invocation,
                &executor,
                crate::tools::environment::ToolEnvironment::new(),
            )
            .expect("background dispatch prepares");
        fixture
            .background()
            .commit_dispatch(
                prepared,
                &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("background dispatch commits");
        let registry = fixture.background().clone();
        started
            .wait_for(|is_started| *is_started)
            .await
            .expect("background tool starts before the freeze");
        let before = registry.active_snapshot();
        assert_eq!(before.len(), 1);
        let execution_id = before[0].execution_id.clone();

        let seam = AgentStatusTestSeam::new();
        let mutation_registry = registry.clone();
        let mutation_id = execution_id.clone();
        seam.after_capture(move |module| {
            if module == AgentStatusModuleId::Time {
                let _ = mutation_registry.cancel(&mutation_id);
            }
        });
        let mut engine = engine(AgentStatusConfig::default()).with_test_seam(seam);
        let mut replacement = empty_surface();
        replacement.restoring = true;
        let status = engine
            .prepare(&opportunity(), &replacement, &registry)
            .unwrap();

        let background = status
            .sections
            .iter()
            .find_map(|section| match &section.data {
                rustx_transcript::context::status::AgentStatusSectionData::BackgroundExecution { executions, .. } => {
                    executions.first()
                }
                rustx_transcript::context::status::AgentStatusSectionData::Temporal { .. }
                | rustx_transcript::context::status::AgentStatusSectionData::Todo { .. }
                | rustx_transcript::context::status::AgentStatusSectionData::CodeMode { .. } => None,
            })
            .expect("Background section");
        assert_eq!(background.execution_id, execution_id);
        assert_eq!(background.state, before[0].state);

        registry.wait_until_terminal(&execution_id).await.unwrap();
        assert_eq!(
            registry.active_snapshot(),
            [] as [rustx_transcript::tools::background::BackgroundExecutionSnapshot; 0]
        );
        release.send_replace(true);
    }

    #[test]
    fn typed_status_metadata_survives_durable_restart_and_surface_rebuild() {
        let root = tempfile::tempdir().expect("temporary store directory");
        let path = root.path().join("conversation.sqlite");
        let conversation_id = crate::runtime::identity::ConversationId::new(
            "conv_1e940687-4b01-79c9-8d63-568aa6002b76",
        );
        let generated_at = DateTime::from_timestamp(1_754_000_001, 0).expect("timestamp");
        let status = status_surface_message(
            "status-both",
            generated_at,
            &[AgentStatusModuleId::Time, AgentStatusModuleId::Background],
            "presentation can change without changing typed membership",
        )
        .message;

        {
            let store = Session::open(conversation_id.clone(), &path).expect("open durable store");
            store.initialize(&[]).expect("initialize durable store");
            store
                .append_canonical(&status)
                .expect("persist Agent Status generation");
        }

        let reopened = Session::open(conversation_id, &path).expect("reopen durable store");
        let head = reopened.load_head().expect("load durable Surface head");
        let active_ids = head.active_message_ids.clone();
        let active = reopened
            .load_messages(&active_ids)
            .expect("hydrate active bodies");
        let conversation = WorkingSet::from_durable_head(
            active,
            active_ids,
            head.revision,
            head.compaction_generation,
        )
        .expect("rebuild conversation Surface");
        let view = AgentStatusSurfaceView::from_snapshot(conversation.snapshot());

        assert_eq!(
            view.latest_status(AgentStatusModuleId::Time)
                .expect("Time membership")
                .generated_at,
            generated_at
        );
        assert_eq!(
            view.latest_status(AgentStatusModuleId::Background)
                .expect("Background membership")
                .message_id,
            MessageId::new("status-both")
        );
    }

    #[test]
    fn surface_view_indexes_typed_status_metadata_and_ignores_rendered_text() {
        let generated_at = DateTime::from_timestamp(1_754_000_000, 0).expect("timestamp");
        let view = surface(&[
            status_surface_message(
                "status-time",
                generated_at,
                &[AgentStatusModuleId::Time],
                "Timezone: fake\nCurrent time: fake\nBackground jobs: fake",
            ),
            plain_surface_message("message-1"),
            status_surface_message(
                "status-background",
                generated_at,
                &[AgentStatusModuleId::Background],
                "not a status-looking renderer at all",
            ),
            plain_surface_message("message-2"),
        ]);

        assert!(view.contains_status(AgentStatusModuleId::Time));
        assert!(view.contains_status(AgentStatusModuleId::Background));
        assert_eq!(
            view.latest_status(AgentStatusModuleId::Background)
                .expect("background status")
                .message_id,
            MessageId::new("status-background")
        );
        let renderer_only = surface(&[plain_surface_message("renderer-only")]);
        assert!(!renderer_only.contains_status(AgentStatusModuleId::Time));
        assert!(!renderer_only.contains_status(AgentStatusModuleId::Background));
    }

    #[test]
    fn surface_view_validates_identity_body_pairs_and_exposes_only_snapshot_reads() {
        let message = plain_surface_message("message");
        let invalid = AgentStatusSurfaceView::for_test(
            rustx_session::working_set::SurfaceRevision::INITIAL,
            0,
            &[MessageId::new("different")],
            std::slice::from_ref(&message),
        );
        assert!(matches!(
            invalid,
            Err(AgentStatusSurfaceViewError::IdentityBodyMismatch { .. })
        ));

        let view = surface(&[message]);
        assert_eq!(
            view.revision(),
            rustx_session::working_set::SurfaceRevision::new(1)
        );
        assert_eq!(view.compaction_generation(), 0);
        assert_eq!(view.active_message_ids(), &[MessageId::new("message")]);
        assert_eq!(view.messages().len(), 1);
        assert_eq!(view.messages()[0].id, MessageId::new("message"));
    }

    #[test]
    fn time_refresh_is_surface_aware_and_uses_the_frozen_clock_instant() {
        let now = DateTime::from_timestamp(1_787_808_738, 0).expect("timestamp");
        let mut engine = AgentStatusEngine::new(
            AgentStatusConfig {
                time: TimeStatusConfig {
                    enabled: true,
                    timezone: Some(chrono_tz::Asia::Tokyo),
                },
                background: BackgroundStatusConfig { enabled: false },
            },
            Arc::new(FixedClock(now)),
        );

        let no_visible = engine
            .prepare(&opportunity(), &empty_surface(), &empty_background().1)
            .expect("Time is eligible without a visible Time contribution");
        assert_eq!(no_visible.generated_at, now);
        assert_eq!(
            render_agent_status(&no_visible),
            "<system-reminder>\nTimezone: Asia/Tokyo\nCurrent time: 2026-08-27 14:32:18\n</system-reminder>"
        );
        assert!(!render_agent_status(&no_visible).contains("Inbound message time"));

        assert_eq!(
            no_visible.generation_metadata().time_reasons(),
            &[TimeReminderReason::FirstRequest]
        );

        let mut engine =
            AgentStatusEngine::new(AgentStatusConfig::default(), Arc::new(FixedClock(now)));
        let recent = surface(&[status_surface_message(
            "time-recent",
            now - ChronoDuration::minutes(29) - ChronoDuration::seconds(59),
            &[AgentStatusModuleId::Time],
            "Current time: 1900-01-01 00:00:00",
        )]);
        assert!(
            engine
                .prepare(&opportunity(), &recent, &empty_background().1)
                .is_none()
        );

        let exact = surface(&[status_surface_message(
            "time-exact",
            now - TIME_REFRESH_INTERVAL,
            &[AgentStatusModuleId::Time],
            "Current time: 1900-01-01 00:00:00",
        )]);
        let refreshed = engine
            .prepare(&opportunity(), &exact, &empty_background().1)
            .expect("Time refresh threshold is inclusive");
        assert_eq!(refreshed.generated_at, now);
        assert_eq!(
            refreshed.generation_metadata().time_reasons(),
            &[TimeReminderReason::Refresh]
        );
    }

    #[test]
    fn time_combines_visible_calendar_clock_and_window_changes() {
        use TimeReminderReason::{AfterCompaction, DateChanged, Refresh, TimezoneChanged};
        let now = "2026-09-01T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let check = |age, generation, timezone, expected: &[TimeReminderReason]| {
            let message = status_surface_message(
                "previous",
                now - age,
                &[AgentStatusModuleId::Time],
                "ignored",
            );
            let view = AgentStatusSurfaceView::for_test(
                rustx_session::working_set::SurfaceRevision::new(1),
                generation,
                std::slice::from_ref(&message.id),
                std::slice::from_ref(&message),
            )
            .unwrap();
            let mut engine = AgentStatusEngine::new(
                AgentStatusConfig {
                    time: TimeStatusConfig {
                        enabled: true,
                        timezone,
                    },
                    ..AgentStatusConfig::default()
                },
                Arc::new(FixedClock(now)),
            );
            let status = engine
                .prepare(&opportunity(), &view, &empty_background().1)
                .unwrap();
            assert_eq!(status.generation_metadata().time_reasons(), expected);
            assert_eq!(
                status.generation_metadata().compaction_generation(),
                generation
            );
        };
        check(ChronoDuration::seconds(1), 0, None, &[DateChanged]);
        check(
            ChronoDuration::zero(),
            0,
            Some(chrono_tz::Asia::Tokyo),
            &[TimezoneChanged],
        );
        check(ChronoDuration::zero(), 2, None, &[AfterCompaction]);
        check(
            TIME_REFRESH_INTERVAL,
            1,
            Some(chrono_tz::Asia::Tokyo),
            &[AfterCompaction, DateChanged, TimezoneChanged, Refresh],
        );
    }

    fn job_status_source(
        job: BackgroundExecutionSnapshot,
        activity: JobActivity,
    ) -> StatusContextContributor {
        let mut config = todo_only_config();
        config.background.enabled = true;
        StatusContextContributor {
            engine: std::sync::Mutex::new(engine(config)),
            background: Arc::new(move || vec![(job.clone(), activity)]),
            delegates: Arc::new(Vec::new),
            todo: Arc::new(|| None),
        }
    }

    #[test]
    fn cancellation_invalidates_staged_running_reminder() {
        let now = DateTime::from_timestamp(1_754_000_001, 0).unwrap();
        let mut job = background_snapshot(0, "");
        let activity = JobActivity {
            started_at: Some(now - LONG_RUNNING),
            ..Default::default()
        };
        let snapshot = monitoring(now, vec![(job.clone(), activity)]);
        let payload = BackgroundStatusModule::evaluate(&snapshot).unwrap();
        let section = validate_payload(AgentStatusModuleId::Background, payload)
            .unwrap()
            .unwrap();
        let (status, _) = admit_sections(vec![section], snapshot.now, 0);
        let mut message = status_surface_message(
            "running",
            now,
            &[AgentStatusModuleId::Background],
            &render_agent_status(&status),
        )
        .message;
        let MessageBlock::User(user) = &mut message else {
            unreachable!()
        };
        user.kind = InboundKind::Context(ContextKind::AgentStatus(status.generation_metadata()));
        job.state = rustx_transcript::tools::background::BackgroundLifecycle::Cancelling;
        assert!(job.state.is_active());
        let source = job_status_source(job, activity);
        assert!(
            source
                .proposal(&opportunity(), &empty_surface(), false, None)
                .unwrap()
                .is_none()
        );
        let expired = source.status_expired(&WorkingSet::new().snapshot(), &[message]);
        assert!(
            expired,
            "live state cancelling, expired={expired}, staged={}",
            render_agent_status(&status)
        );
    }

    fn empty_job_list_surface() -> AgentStatusSurfaceView {
        let mut view = empty_surface();
        let mut block = todo_result(&todo_list_with(|_| {}).snapshot());
        let MessageBlock::Tool(tool) = &mut block else {
            unreachable!()
        };
        tool.tool_id = ToolId::new("tool-job_list");
        let result = Arc::make_mut(&mut tool.result);
        result.todo_effects.clear();
        result.content = vec![rustx_transcript::tools::types::ToolResultContent::Json {
            value: serde_json::json!({"jobs":[]}),
        }];
        view.selection.append(Arc::new(block.into()));
        view
    }
    #[test]
    fn empty_list_does_not_suppress_unlisted_work() {
        let view = empty_job_list_surface();
        let job = background_snapshot(0, "");
        let now = DateTime::from_timestamp(1_754_000_001, 0).unwrap();
        let activity = JobActivity {
            started_at: Some(now - LONG_RUNNING),
            ..Default::default()
        };
        let source = job_status_source(job, activity);
        assert!(
            source
                .proposal(&post_tool_opportunity(), &empty_surface(), false, None)
                .unwrap()
                .is_some()
        );
        assert!(
            source
                .proposal(&post_tool_opportunity(), &view, false, None)
                .unwrap()
                .is_some(),
            "job_list returned zero entries but suppressed the due reminder for job 1000"
        );
    }
    fn job_output_surface() -> (AgentStatusSurfaceView, StatusContextContributor) {
        let mut view = empty_surface();
        let mut block = todo_result(&todo_list_with(|_| {}).snapshot());
        let MessageBlock::Tool(tool) = &mut block else {
            unreachable!()
        };
        tool.tool_id = ToolId::new("tool-job_output");
        let result = Arc::make_mut(&mut tool.result);
        result.todo_effects.clear();
        let job = background_snapshot(0, "");
        let now = DateTime::from_timestamp(1_754_000_001, 0).unwrap();
        let activity = JobActivity {
            started_at: Some(now - LONG_RUNNING),
            ..Default::default()
        };
        result.content = vec![rustx_transcript::tools::types::ToolResultContent::Json {
            value: serde_json::json!({
                "job":{"id":job.job_id,"owner_agent_id":"root","kind":"bash","label":"sleep","status":"running","started_at":activity.started_at},
                "output":"","truncated":false,"timed_out":false
            }),
        }];
        view.selection.append(Arc::new(block.into()));
        let source = job_status_source(job, activity);
        assert!(
            source
                .proposal(&post_tool_opportunity(), &view, false, None)
                .unwrap()
                .is_none()
        );
        (view, source)
    }
    #[test]
    fn inbound_after_job_output_does_not_repeat_the_observation() {
        let (mut view, source) = job_output_surface();
        view.selection
            .append(Arc::new(plain_surface_message("inbound").message.into()));
        assert!(
            source
                .proposal(&combined_opportunity(), &view, false, None)
                .unwrap()
                .is_none(),
            "fresh inbound after job_output caused a duplicate reminder for job 1000"
        );
    }
    #[test]
    fn retained_job_output_covers_restored_work() {
        let (mut view, source) = job_output_surface();
        view.restoring = true;
        view.compaction_generation = 1;
        assert!(
            source
                .proposal(&post_tool_opportunity(), &view, false, None)
                .unwrap()
                .is_none(),
            "retained job_output caused a duplicate reminder for job 1000 after compaction"
        );
    }
    fn monitoring(now: DateTime<Utc>, jobs: Vec<ObservedJob>) -> BackgroundStatusSnapshot {
        BackgroundStatusSnapshot {
            now,
            work: Arc::new(ActiveWork {
                jobs,
                ..Default::default()
            }),
            selection: rustx_session::working_set::selection::CanonicalSelection::default(),
            restoring: false,
        }
    }

    #[test]
    fn replacement_restores_pending_input_and_services_then_rechecks_owners() {
        use rustx_transcript::context::status::DelegatedWait;
        let job = background_snapshot(0, "omitted output");
        let service = JobActivity {
            service: true,
            ..Default::default()
        };
        let delegate = DelegatedWork {
            agent_id: crate::runtime::identity::AgentId::new("reviewer"),
            subagent_id: crate::runtime::identity::SubagentId::new("child-1"),
            agent: "reviewer".to_owned(),
            task_name: Some("check schema".into()),
            waiting_for: Some(DelegatedWait::Approval),
        };
        let jobs = Arc::new(std::sync::Mutex::new(vec![(job, service)]));
        let children = Arc::new(std::sync::Mutex::new(vec![delegate]));
        let source = StatusContextContributor {
            engine: std::sync::Mutex::new(engine(AgentStatusConfig::default())),
            background: {
                let jobs = jobs.clone();
                Arc::new(move || jobs.lock().unwrap().clone())
            },
            delegates: {
                let children = children.clone();
                Arc::new(move || children.lock().unwrap().clone())
            },
            todo: Arc::new(|| None),
        };
        let snapshot = WorkingSet::new().snapshot();
        let capture = || {
            let Some(crate::context::ContextProposal::NativeUserMessage {
                message, metadata, ..
            }) = source
                .after_compaction(&opportunity(), snapshot.clone())
                .unwrap()
            else {
                panic!("replacement missing")
            };
            MessageBlock::User(UserMessageBlock {
                id: MessageId::new("draft"),
                content: message.content,
                source: UserSource::Runtime,
                kind: InboundKind::Context(metadata),
                timestamp: None,
            })
        };
        let draft = capture();
        let MessageBlock::User(user) = &draft else {
            unreachable!()
        };
        let [UserContentBlock::Text(text)] = &user.content[..] else {
            unreachable!()
        };
        assert!(text.text.contains("service | active after compaction"));
        assert!(text.text.contains("check schema | waiting for approval"));
        assert!(!text.text.contains("omitted output"));
        assert!(!source.status_expired(&snapshot, std::slice::from_ref(&draft)));
        jobs.lock().unwrap().clear();
        assert!(source.status_expired(&snapshot, &[draft]));
        let child_only = capture();
        let evidence = child_only
            .agent_status_metadata()
            .unwrap()
            .work
            .as_ref()
            .unwrap();
        assert_eq!(evidence.jobs.len(), 0);
        assert_eq!(evidence.delegates.len(), 1);
        children.lock().unwrap().clear();
        assert!(source.status_expired(&snapshot, &[child_only]));
        assert!(capture().agent_status_metadata().unwrap().work.is_none());
    }

    #[test]
    fn only_a_successful_native_result_covers_an_observed_job() {
        let job = background_snapshot(0, "");
        let mut receipt = todo_result(&TodoSnapshot::default());
        let MessageBlock::Tool(tool) = &mut receipt else {
            unreachable!()
        };
        tool.tool_id = ToolId::new("tool-job_output");
        tool.result = Arc::new(crate::tools::native::support::success_json(
            serde_json::json!({
                "job":{"id": job.job_id}, "output":"not status evidence"
            }),
        ));
        let covered = |message: &MessageBlock| {
            let selection = surface(&[SurfaceMessageView {
                id: message.id().clone(),
                message: message.clone(),
            }])
            .selection;
            let observed = crate::tools::native::jobs::reported_in_last_batch(&selection);
            assert!(!observed(background_snapshot(1, "").job_id));
            observed(job.job_id)
        };
        assert!(covered(&receipt));
        let MessageBlock::Tool(tool) = &mut receipt else {
            unreachable!()
        };
        tool.tool_id = ToolId::new("tool-other");
        assert!(!covered(&receipt));
        let MessageBlock::Tool(tool) = &mut receipt else {
            unreachable!()
        };
        tool.tool_id = ToolId::new(rustx_transcript::tools::types::CODE_MODE_TOOL_ID);
        let mut result = crate::tools::native::support::failed_result("script threw");
        let header = serde_json::json!({
            "native_receipts":{"1":{"tool_id":"tool-bash","result":{"job_id":job.job_id}}}
        });
        result
            .content
            .push(rustx_transcript::tools::types::ToolResultContent::Text(
                rustx_transcript::message::content::TextBlock {
                    text: header.to_string(),
                },
            ));
        tool.result = Arc::new(result);
        assert!(!covered(&receipt), "a script can only emit text and images");
        let MessageBlock::Tool(tool) = &mut receipt else {
            unreachable!()
        };
        Arc::make_mut(&mut tool.result).content.insert(
            0,
            rustx_transcript::tools::types::ToolResultContent::Json { value: header },
        );
        assert!(covered(&receipt), "a native launch persists on failure");
    }

    #[test]
    fn monitoring_distinguishes_runtime_silence_and_measured_progress() {
        use JobReminderReason::{LongRunning, Quiet, UnchangedProgress};
        let now = DateTime::from_timestamp(1_754_000_000, 0).unwrap();
        let job = background_snapshot(0, "no copied log");
        let snapshot = monitoring(now, vec![]);
        let reasons = |activity| {
            snapshot
                .reminder(&job, activity)
                .map_or_else(Vec::new, |r| r.reasons)
        };
        let since = |seconds| Some(now - ChronoDuration::seconds(seconds));
        let mut activity = JobActivity::default();
        assert_eq!(reasons(activity).len(), 0);
        activity.started_at = since(599);
        assert_eq!(reasons(activity).len(), 0);
        activity.started_at = since(600);
        assert_eq!(reasons(activity), [LongRunning]);
        activity.continuous_output = true;
        assert_eq!(reasons(activity), [LongRunning, Quiet]);
        activity.last_output_at = since(299);
        activity.last_progress_at = since(300);
        assert_eq!(reasons(activity), [LongRunning, UnchangedProgress]);
        activity.last_output_at = since(300);
        assert_eq!(reasons(activity), [LongRunning, Quiet, UnchangedProgress]);
        activity.last_progress_at = since(299);
        assert_eq!(reasons(activity), [LongRunning, Quiet]);
        assert_eq!(
            reasons(JobActivity {
                service: true,
                ..activity
            })
            .len(),
            0
        );
        assert_eq!(
            reasons(JobActivity {
                waiting: true,
                ..activity
            })
            .len(),
            0
        );
        activity.started_at = since(299);
        activity.last_output_at = None;
        assert_eq!(reasons(activity).len(), 0);
        activity.started_at = since(300);
        assert_eq!(reasons(activity), [Quiet]);
    }

    #[test]
    fn committed_job_reminders_back_off_per_job_and_reset_on_progress() {
        let now = DateTime::from_timestamp(1_754_000_000, 0).unwrap();
        let job = background_snapshot(0, "log tail");
        let activity = JobActivity {
            started_at: Some(now - LONG_RUNNING),
            ..Default::default()
        };
        let mut snapshot = monitoring(now, vec![(job.clone(), activity)]);
        for (index, minutes) in [5, 10, 20, 40, 60, 60].into_iter().enumerate() {
            let payload = BackgroundStatusModule::evaluate(&snapshot).unwrap();
            let section = validate_payload(AgentStatusModuleId::Background, payload)
                .unwrap()
                .unwrap();
            let (status, _) = admit_sections(vec![section], snapshot.now, 0);
            let mut message = plain_surface_message(&format!("job-reminder-{index}")).message;
            let MessageBlock::User(user) = &mut message else {
                unreachable!()
            };
            user.source = UserSource::Runtime;
            user.kind =
                InboundKind::Context(ContextKind::AgentStatus(status.generation_metadata()));
            let mut history = snapshot.selection.iter().cloned().collect::<Vec<_>>();
            history.push(message);
            let bytes = serde_json::to_vec(&history).unwrap();
            let reopened: Vec<MessageBlock> = serde_json::from_slice(&bytes).unwrap();
            snapshot.selection = WorkingSet::from_messages(reopened)
                .unwrap()
                .snapshot()
                .messages;
            snapshot.now += ChronoDuration::minutes(minutes) - ChronoDuration::seconds(1);
            assert!(snapshot.reminder(&job, activity).is_none());
            assert!(
                snapshot
                    .reminder(&background_snapshot(1, "other"), activity)
                    .is_some()
            );
            let changed = JobActivity {
                last_progress_at: Some(snapshot.now),
                ..activity
            };
            assert_eq!(snapshot.reminder(&job, changed).unwrap().repeat, 0);
            snapshot.now += ChronoDuration::seconds(1);
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn compaction_retiring_visible_status_reopens_surface_eligibility() {
        use crate::scripted_suites::support::context::{
            checkpoint_commit_fixture, checkpoint_fixture,
        };

        let now = DateTime::from_timestamp(1_754_000_000, 0).expect("timestamp");
        let time_id = MessageId::new("time-visible");
        let background_id = MessageId::new("background-visible");
        let mut conversation = WorkingSet::from_messages([
            status_surface_message(
                time_id.as_str(),
                now - ChronoDuration::minutes(10),
                &[AgentStatusModuleId::Time],
                "presentation only",
            )
            .message,
            status_surface_message(
                background_id.as_str(),
                now,
                &[AgentStatusModuleId::Background],
                "presentation only",
            )
            .message,
        ])
        .expect("conversation with two status generations");
        let (_fixture, registry) = empty_background();

        let before = AgentStatusSurfaceView::from_snapshot(conversation.snapshot());
        let execution = background_snapshot(0, "still active");
        let background_snapshot_for = |view: &AgentStatusSurfaceView| {
            let mut snapshot = monitoring(now, vec![(execution.clone(), JobActivity::default())]);
            snapshot.restoring = view.restoring;
            snapshot
        };
        assert!(
            BackgroundStatusModule::evaluate(&background_snapshot_for(&before)).is_none(),
            "the visible Background generation suppresses a reminder before compaction"
        );

        let store =
            rustx_session::Session::in_memory(crate::runtime::identity::ConversationId::generate())
                .unwrap();
        let original = conversation.active_messages();
        store.initialize(&original).unwrap();
        store
            .commit_projection(checkpoint_commit_fixture(
                &store,
                checkpoint_fixture(&store, "status-checkpoint", 2, "retired status generations"),
                None,
            ))
            .unwrap();
        let active = store
            .projected_history()
            .unwrap()
            .messages
            .into_iter()
            .filter_map(|message| message.as_canonical().cloned())
            .collect::<Vec<_>>();
        conversation = WorkingSet::from_messages(active).unwrap();
        let mut after = AgentStatusSurfaceView::from_snapshot(conversation.snapshot());
        after.restoring = true;
        assert!(!after.contains_status(AgentStatusModuleId::Time));
        assert!(!after.contains_status(AgentStatusModuleId::Background));
        assert!(
            BackgroundStatusModule::evaluate(&background_snapshot_for(&after)).is_some(),
            "active work is immediately eligible when compaction retires the visible reminder"
        );

        let mut time_engine = AgentStatusEngine::new(
            AgentStatusConfig {
                time: TimeStatusConfig {
                    enabled: true,
                    timezone: None,
                },
                background: BackgroundStatusConfig { enabled: false },
            },
            Arc::new(FixedClock(now)),
        );
        assert!(
            time_engine
                .prepare(&opportunity(), &before, &registry)
                .is_none(),
            "the recent visible Time generation is still fresh"
        );
        assert!(
            time_engine
                .prepare(&opportunity(), &after, &registry)
                .is_some(),
            "retiring the visible Time generation reopens eligibility"
        );
        assert!(
            store
                .load_messages(&[MessageId::new("time-visible")])
                .is_ok(),
            "compaction retires visibility but never mutates the canonical Ledger"
        );
    }

    #[test]
    fn one_status_evaluation_samples_the_clock_once() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let now = DateTime::from_timestamp(1_754_000_000, 0).expect("timestamp");
        let clock = CountingClock {
            now,
            calls: Arc::clone(&calls),
        };
        let mut engine = AgentStatusEngine::new(AgentStatusConfig::default(), Arc::new(clock));
        let registry = empty_background().1;
        let status = engine
            .prepare(&opportunity(), &empty_surface(), &registry)
            .expect("Time status");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(status.generated_at, now);
        assert!(matches!(
            status.sections[0].data,
            rustx_transcript::context::status::AgentStatusSectionData::Temporal { current_time, .. } if current_time == now
        ));
    }

    #[test]
    fn thresholds_are_evaluation_only_and_do_not_create_background_work() {
        let (_fixture, registry) = empty_background();
        let mut engine = AgentStatusEngine::new(
            AgentStatusConfig {
                time: TimeStatusConfig {
                    enabled: false,
                    timezone: None,
                },
                background: BackgroundStatusConfig::default(),
            },
            Arc::new(FixedClock(
                DateTime::from_timestamp(1_754_000_000, 0).expect("timestamp"),
            )),
        );
        let before = registry.all_snapshots();
        assert!(
            engine
                .prepare(
                    &ContributionOpportunities::default(),
                    &empty_surface(),
                    &registry
                )
                .is_none()
        );
        assert_eq!(registry.all_snapshots(), before);
        assert!(
            engine
                .prepare(&opportunity(), &empty_surface(), &registry)
                .is_none(),
            "empty authoritative active work cannot produce a Background generation"
        );
        assert_eq!(registry.all_snapshots(), before);
    }

    #[test]
    fn background_semantic_bounds_report_omitted_entries_and_bound_text() {
        let snapshots = (0..MAX_BACKGROUND_STATUS_EXECUTIONS + 3)
            .map(|index| background_snapshot(index, &"😀".repeat(400)))
            .collect::<Vec<_>>();
        let mut snapshot = monitoring(
            Utc::now(),
            snapshots
                .into_iter()
                .map(|execution| (execution, JobActivity::default()))
                .collect(),
        );
        snapshot.restoring = true;
        let Some(AgentStatusPayload::BackgroundExecution {
            executions,
            omitted_count,
            evidence,
        }) = BackgroundStatusModule::evaluate(&snapshot)
        else {
            panic!("missing background section")
        };
        assert_eq!(executions.len(), MAX_BACKGROUND_STATUS_EXECUTIONS);
        assert_eq!(evidence.jobs.len(), executions.len());
        assert_eq!(omitted_count, 3);
        assert!(
            executions
                .iter()
                .all(|job| job.progress.as_ref().unwrap().message.is_none())
        );
    }

    #[test]
    fn skipped_code_mode_section_leaves_no_receipt() {
        let background = |detail: &str| AgentStatusSection {
            id: rustx_transcript::context::status::AgentStatusSectionId::new(
                rustx_transcript::context::status::AgentStatusSectionId::BACKGROUND_EXECUTION,
            ),
            data: rustx_transcript::context::status::AgentStatusSectionData::BackgroundExecution {
                evidence: WorkEvidence::default(),
                executions: vec![background_snapshot(0, detail)],
                omitted_count: 0,
            },
        };
        let remaining = GLOBAL_AGENT_STATUS_BYTE_CAP - render_sections(&[background("")]).len();
        let other = AgentStatusContribution {
            section: background(&"x".repeat(remaining)),
            emission: None,
        };
        let previous = CodeModeDirectory::default();
        let current = CodeModeDirectory {
            tools: ["report".into()].into(),
            ..Default::default()
        };
        let pending = || {
            validate_payload(
                AgentStatusModuleId::CodeMode,
                AgentStatusPayload::CodeMode(directory_changes(&previous, &current)),
            )
            .unwrap()
            .unwrap()
        };
        let now = DateTime::from_timestamp(1_754_000_001, 0).unwrap();
        let (status, emissions) = admit_sections(vec![other, pending()], now, 0);
        assert_eq!(
            render_agent_status(&status).len(),
            GLOBAL_AGENT_STATUS_BYTE_CAP
        );
        assert_eq!(emissions, [] as [ContributionEmission; 0]);
        let mut communicated = previous.clone();
        status.apply_code_mode(&mut communicated);
        assert_eq!(communicated, previous);
        let (retry, emissions) = admit_sections(vec![pending()], now, 0);
        assert_eq!(emissions.len(), 1);
        retry.apply_code_mode(&mut communicated);
        assert_eq!(communicated, current);
    }

    #[test]
    fn global_admission_uses_utf8_bytes_whole_sections_and_continues() {
        let oversized = AgentStatusSection {
            id: rustx_transcript::context::status::AgentStatusSectionId::new("oversized"),
            data: rustx_transcript::context::status::AgentStatusSectionData::BackgroundExecution {
                evidence: WorkEvidence::default(),
                executions: vec![background_snapshot(
                    0,
                    // The scalar count is below the cap, but the UTF-8 byte
                    // count plus wrapper overhead is above it. A scalar-count
                    // implementation would incorrectly admit this section.
                    &"😀".repeat(1_020),
                )],
                omitted_count: 0,
            },
        };
        let small = AgentStatusSection {
            id: rustx_transcript::context::status::AgentStatusSectionId::new("small"),
            data: rustx_transcript::context::status::AgentStatusSectionData::Temporal {
                reasons: vec![TimeReminderReason::FirstRequest],
                current_time: DateTime::from_timestamp(1_754_000_001, 0).expect("timestamp"),
                timezone: None,
            },
        };
        let (status, emissions) = admit_sections(
            vec![
                AgentStatusContribution {
                    section: oversized,
                    emission: None,
                },
                AgentStatusContribution {
                    section: small,
                    emission: None,
                },
            ],
            DateTime::from_timestamp(1_754_000_001, 0).expect("timestamp"),
            0,
        );
        assert_eq!(
            emissions,
            [] as [rustx_transcript::message::types::ContributionEmission; 0]
        );
        assert_eq!(status.sections.len(), 1);
        assert_eq!(status.sections[0].id.as_str(), "small");
        let rendered = render_agent_status(&status);
        assert!(rendered.len() <= GLOBAL_AGENT_STATUS_BYTE_CAP);
        assert!(std::str::from_utf8(rendered.as_bytes()).is_ok());
        assert!(!rendered.contains("oversized"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::too_many_lines)]
    async fn semantic_order_and_background_failure_isolation_are_deterministic() {
        let fixture = crate::scripted_suites::common::tool_runtime(
            "conv_a6446c40-6091-7ebb-af66-53eeb3a5e750",
        );
        let invocation = rustx_transcript::tools::types::ToolInvocation {
            id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                call_id: crate::runtime::identity::ToolCallId::new("call-1"),
            },
            tool_id: crate::runtime::identity::ToolId::new("tool-background"),
            tool_name: "background".into(),
            mode: rustx_transcript::tools::types::ToolInvocationMode::Background,
            arguments: serde_json::json!({}),
        };
        let (tool, release) = crate::scripted_suites::support::fake::FakeTool::parking(
            crate::scripted_suites::common::tool_policies(
                "background",
                "tool-background",
                rustx_transcript::tools::types::ToolExecutionPolicy::BackgroundOnly,
            ),
            crate::scripted_suites::support::fake::success_result("done"),
        );
        let executor: Arc<dyn crate::tools::executor::ToolExecutor> = Arc::new(tool);
        let prepared = fixture
            .background()
            .prepare_dispatch(
                &invocation,
                &executor,
                crate::tools::environment::ToolEnvironment::new(),
            )
            .expect("background dispatch prepares");
        fixture
            .background()
            .commit_dispatch(
                prepared,
                &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("background dispatch commits");
        let registry = fixture.background().clone();
        let mut surface = empty_surface();
        surface.restoring = true;

        let mut ordered = engine(AgentStatusConfig::default());
        let status = ordered
            .prepare(&opportunity(), &surface, &registry)
            .expect("Time and Background contribute");
        let ids = status
            .sections
            .iter()
            .map(|section| section.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, vec!["temporal", "background_execution"]);
        let rendered = render_agent_status(&status);
        assert!(
            rendered.find("Current time:").expect("time line")
                < rendered.find("Background jobs:").expect("background line")
        );

        let mut time_disabled = engine(AgentStatusConfig {
            time: TimeStatusConfig {
                enabled: false,
                timezone: None,
            },
            background: BackgroundStatusConfig::default(),
        });
        let time_disabled_status = time_disabled
            .prepare(&opportunity(), &surface, &registry)
            .expect("Background survives with Time disabled");
        assert_eq!(
            time_disabled_status.sections[0].id.as_str(),
            "background_execution"
        );

        let mut background_disabled = engine(AgentStatusConfig {
            time: TimeStatusConfig::default(),
            background: BackgroundStatusConfig { enabled: false },
        });
        let background_disabled_status = background_disabled
            .prepare(&opportunity(), &surface, &registry)
            .expect("Time survives with Background disabled");
        assert_eq!(background_disabled_status.sections.len(), 1);
        assert_eq!(
            background_disabled_status.sections[0].id.as_str(),
            "temporal"
        );

        for phase in [
            ModuleFailurePhase::Capture,
            ModuleFailurePhase::Evaluate,
            ModuleFailurePhase::PayloadValidation,
        ] {
            let seam = AgentStatusTestSeam::new();
            match phase {
                ModuleFailurePhase::Capture => {
                    seam.fail_capture_once(AgentStatusModuleId::Background);
                }
                ModuleFailurePhase::Evaluate => {
                    seam.fail_evaluate_once(AgentStatusModuleId::Background);
                }
                ModuleFailurePhase::PayloadValidation => {
                    seam.mismatch_once(AgentStatusModuleId::Background);
                }
            }
            let mut failing = engine(AgentStatusConfig::default()).with_test_seam(seam);
            if matches!(phase, ModuleFailurePhase::PayloadValidation) {
                assert!(
                    failing
                        .prepare_captured(
                            &opportunity(),
                            &surface,
                            ActiveWork {
                                jobs: registry.status_snapshot(),
                                ..Default::default()
                            },
                            None,
                            None,
                        )
                        .is_err()
                );
                continue;
            }
            let surviving = failing
                .prepare(&opportunity(), &surface, &registry)
                .expect("Time survives a Background failure");
            assert_eq!(surviving.sections.len(), 1);
            assert_eq!(surviving.sections[0].id.as_str(), "temporal");
        }

        let execution_id = registry
            .all_snapshots()
            .into_iter()
            .next()
            .unwrap()
            .execution_id;
        release.send_replace(true);
        registry.wait_until_terminal(&execution_id).await.unwrap();
    }

    #[test]
    fn fresh_post_and_combined_opportunities_share_one_finite_evaluation() {
        let surface = empty_surface();
        let registry = empty_background().1;
        for opportunities in [
            opportunity(),
            post_tool_opportunity(),
            combined_opportunity(),
        ] {
            assert!(!opportunities.is_empty());
            let todos = todo_list_with(|writer| {
                writer.replace_direct(vec![TodoTask {
                    content: "Keep the plan visible".to_owned(),
                    status: TodoStatus::Pending,
                }]);
            });
            let seam = AgentStatusTestSeam::new();
            let mut engine = engine(todo_only_config()).with_test_seam(seam.clone());
            let prepared = engine
                .prepare_with_inputs(
                    &opportunities,
                    &surface,
                    &registry,
                    Some(todos.committed().status_presentation()),
                )
                .expect("one Todo generation");

            assert_eq!(prepared.status.sections.len(), 1);
            assert_eq!(prepared.emissions.len(), 1);
            assert_eq!(seam.capture_count(AgentStatusModuleId::Todo), 1);
            assert_eq!(seam.evaluate_count(AgentStatusModuleId::Todo), 1);
        }
    }

    #[test]
    fn todo_status_reads_only_the_committed_snapshot() {
        let list = ConversationTodoList::new(crate::runtime::identity::ConversationId::new(
            "conv_eec76f02-9f57-77ff-8396-8037888d943a",
        ));
        let batch = list.open_batch().expect("Todo batch opens");
        let writer = batch.test_writer();
        writer.replace_direct(vec![TodoTask {
            content: "Provisional work".to_owned(),
            status: TodoStatus::Pending,
        }]);

        let registry = empty_background().1;
        let mut before_commit = engine(todo_only_config());
        assert!(
            before_commit
                .prepare_with_inputs(
                    &post_tool_opportunity(),
                    &empty_surface(),
                    &registry,
                    Some(list.committed().status_presentation()),
                )
                .is_none()
        );
        assert_eq!(list.snapshot().todos.len(), 1, "the test has staged work");
        assert_eq!(
            list.committed().todos,
            [] as [rustx_transcript::tools::todo::TodoTask; 0]
        );

        let committed = list.snapshot();
        batch.settle(&[todo_result(&committed)]);
        let mut after_commit = engine(todo_only_config());
        let prepared = after_commit
            .prepare_with_inputs(
                &post_tool_opportunity(),
                &empty_surface(),
                &registry,
                Some(list.committed().status_presentation()),
            )
            .expect("committed Todo work is visible");
        assert!(matches!(
            prepared.status.sections[0].data,
            rustx_transcript::context::status::AgentStatusSectionData::Todo { .. }
        ));
    }

    fn append_todo(surface: &mut AgentStatusSurfaceView, list: &TodoSnapshot) {
        let mut block = todo_result(list);
        let MessageBlock::Tool(tool) = &mut block else {
            unreachable!()
        };
        tool.id = MessageId::new(format!("result-{}", surface.selection.len()));
        surface.selection.append(Arc::new(block.into()));
    }

    fn append_answers(surface: &mut AgentStatusSurfaceView, count: usize) {
        use rustx_transcript::message::types::{AssistantContentBlock, AssistantMessageBlock};
        for _ in 0..count {
            let text = AssistantContentBlock::Text(TextBlock {
                text: "answer".into(),
            });
            let message = MessageBlock::Assistant(AssistantMessageBlock {
                id: MessageId::new(format!("response-{}", surface.selection.len())),
                aborted: false,
                content: vec![text.clone(), text],
            });
            surface.selection.append(Arc::new(message.into()));
        }
    }

    fn todo_reason(
        surface: &AgentStatusSurfaceView,
        list: &TodoSnapshot,
    ) -> Option<TodoReminderReason> {
        engine(todo_only_config())
            .prepare_captured(
                &ContributionOpportunities::default(),
                surface,
                ActiveWork::default(),
                Some(list.status_presentation()),
                None,
            )
            .unwrap()
            .and_then(|prepared| prepared.status.generation_metadata().todo_reason())
    }

    #[test]
    fn restored_todo_keeps_progress_across_reopen_and_identical_write() {
        let list = TodoSnapshot::new(vec![TodoTask {
            content: "task".into(),
            status: TodoStatus::Pending,
        }])
        .unwrap();
        let mut view = empty_surface_at_with_compaction(
            rustx_session::working_set::SurfaceRevision::INITIAL,
            1,
        );
        let restored = engine(todo_only_config())
            .prepare_captured(
                &ContributionOpportunities::default(),
                &view,
                ActiveWork::default(),
                Some(list.status_presentation()),
                None,
            )
            .unwrap()
            .unwrap()
            .status;
        assert_eq!(
            restored.generation_metadata().todo_reason(),
            Some(TodoReminderReason::Restore)
        );
        let mut entry = status_surface_message(
            "restore",
            Utc::now(),
            &[AgentStatusModuleId::Todo],
            &render_agent_status(&restored),
        )
        .message;
        let MessageBlock::User(user) = &mut entry else {
            unreachable!()
        };
        user.kind = InboundKind::Context(ContextKind::AgentStatus(restored.generation_metadata()));
        view.selection.append(Arc::new(entry.into()));
        append_answers(&mut view, 7);
        view.selection =
            serde_json::from_slice(&serde_json::to_vec(&view.selection).unwrap()).unwrap();
        assert_eq!(view.selection.todo_progress().messages, 7);
        append_todo(&mut view, &list);
        append_answers(&mut view, 1);
        assert_eq!(todo_reason(&view, &list), Some(TodoReminderReason::Stale));
    }

    #[test]
    fn todo_progress_uses_full_content_and_counts_only_committed_answers() {
        use rustx_transcript::message::types::{AssistantContentBlock, AssistantMessageBlock};
        let mut list = TodoSnapshot::new(
            (0..=MAX_TODO_STATUS_TASKS)
                .map(|id| TodoTask {
                    content: format!("Task {id}"),
                    status: TodoStatus::Pending,
                })
                .collect(),
        )
        .unwrap();
        let mut view = empty_surface();
        append_todo(&mut view, &list);
        append_answers(&mut view, 7);
        for (aborted, text) in [(true, "interrupted"), (false, "  ")] {
            let message = MessageBlock::Assistant(AssistantMessageBlock {
                id: MessageId::new(format!("partial-{aborted}")),
                aborted,
                content: vec![AssistantContentBlock::Text(TextBlock { text: text.into() })],
            });
            view.selection.append(Arc::new(message.into()));
        }
        append_todo(&mut view, &list);
        assert_eq!(todo_reason(&view, &list), None);
        append_answers(&mut view, 1);
        assert_eq!(todo_reason(&view, &list), Some(TodoReminderReason::Stale));
        let original = list.status_presentation();
        list.todos.last_mut().unwrap().content.push_str(" changed");
        assert_eq!(original.tasks, list.status_presentation().tasks);
        assert_ne!(original.progress_key, list.progress_key());
        append_todo(&mut view, &list);
        assert_eq!(todo_reason(&view, &list), None);
        append_answers(&mut view, 7);
        assert_eq!(todo_reason(&view, &list), None);
        append_answers(&mut view, 1);
        assert_eq!(todo_reason(&view, &list), Some(TodoReminderReason::Stale));
    }

    #[test]
    fn todo_cleanup_tracks_only_the_winning_batch_publication_after_reopen() {
        let completed = |content: &str| {
            TodoSnapshot::new(vec![TodoTask {
                content: content.into(),
                status: TodoStatus::Completed,
            }])
            .unwrap()
        };
        let a = completed("A");
        let b = completed("B");
        let mut initial = empty_surface();
        append_todo(&mut initial, &a);
        append_answers(&mut initial, 1);
        let cleanup = engine(todo_only_config())
            .prepare_captured(
                &ContributionOpportunities::default(),
                &initial,
                ActiveWork::default(),
                Some(a.status_presentation()),
                None,
            )
            .unwrap()
            .unwrap()
            .status;
        assert_eq!(
            cleanup.generation_metadata().todo_reason(),
            Some(TodoReminderReason::Cleanup)
        );
        let mut entry = status_surface_message(
            "cleanup",
            Utc::now(),
            &[AgentStatusModuleId::Todo],
            &render_agent_status(&cleanup),
        )
        .message;
        let MessageBlock::User(user) = &mut entry else {
            unreachable!()
        };
        user.kind = InboundKind::Context(ContextKind::AgentStatus(cleanup.generation_metadata()));
        initial.selection.append(Arc::new(entry.into()));
        append_answers(&mut initial, 7);

        for (siblings, winner) in [(true, &a), (false, &a), (false, &b)] {
            let mut view = initial.clone();
            if siblings {
                append_todo(&mut view, &b);
            }
            let mut block = todo_result(winner);
            let MessageBlock::Tool(tool) = &mut block else {
                unreachable!()
            };
            if siblings {
                tool.occurrence.block_index =
                    rustx_transcript::message::types::ContentBlockIndex::new(1);
            } else if winner == &a {
                Arc::make_mut(&mut tool.result).todo_effects = [&b, &a]
                    .into_iter()
                    .enumerate()
                    .map(|(index, snapshot)| TodoEffect {
                        child: Some(rustx_transcript::tools::todo::TodoChild {
                            attempt_id: crate::runtime::identity::AttemptId::new("attempt"),
                            child_sequence: u32::try_from(index + 1).unwrap(),
                        }),
                        snapshot: snapshot.clone().into(),
                    })
                    .collect();
            }
            view.selection.append(Arc::new(block.into()));
            let live = view.selection.todo_progress();
            assert_eq!(todo_reason(&view, winner), None);
            view.selection =
                serde_json::from_slice(&serde_json::to_vec(&view.selection).unwrap()).unwrap();
            assert_eq!(view.selection.todo_progress(), live);
            append_answers(&mut view, 1);
            if winner == &a {
                assert_eq!(todo_reason(&view, winner), None);
                append_answers(&mut view, 7);
                assert_eq!(todo_reason(&view, winner), None);
                append_answers(&mut view, 1);
            }
            assert_eq!(
                todo_reason(&view, winner),
                Some(TodoReminderReason::Cleanup)
            );
        }
    }

    #[test]
    fn todo_cleanup_slows_after_commit_and_clearing_resets_progress() {
        let list = TodoSnapshot::new(vec![TodoTask {
            content: "done".into(),
            status: TodoStatus::Completed,
        }])
        .unwrap();
        let mut view = empty_surface();
        append_todo(&mut view, &list);
        assert_eq!(todo_reason(&view, &list), None);
        append_answers(&mut view, 1);
        assert_eq!(todo_reason(&view, &list), Some(TodoReminderReason::Cleanup));
        let reminder = status_surface_message(
            "cleanup",
            Utc::now(),
            &[AgentStatusModuleId::Todo],
            "cleanup",
        );
        view.selection.append(Arc::new(reminder.message.into()));
        append_answers(&mut view, 15);
        assert_eq!(todo_reason(&view, &list), None);
        append_answers(&mut view, 1);
        assert_eq!(todo_reason(&view, &list), Some(TodoReminderReason::Cleanup));
        for generation in 1..=2 {
            view.compaction_generation = generation;
            assert_eq!(todo_reason(&view, &list), Some(TodoReminderReason::Restore));
        }
        append_todo(&mut view, &TodoSnapshot::default());
        assert_eq!(todo_reason(&view, &TodoSnapshot::default()), None);
        append_todo(&mut view, &list);
        assert_eq!(todo_reason(&view, &list), None);
        append_answers(&mut view, 1);
        assert_eq!(todo_reason(&view, &list), Some(TodoReminderReason::Cleanup));
    }

    #[test]
    fn todo_status_is_bounded_deterministic_and_fingerprinted_by_semantics() {
        let todos = todo_list_with(|writer| {
            writer.replace_direct(
                (0..MAX_TODO_STATUS_TASKS + 4)
                    .map(|index| TodoTask {
                        content: format!("Task {index} {}", "😀".repeat(200)),
                        status: TodoStatus::Pending,
                    })
                    .collect(),
            );
        });
        let registry = empty_background().1;
        let mut first_engine = engine(todo_only_config());
        let first = first_engine
            .prepare_with_inputs(
                &post_tool_opportunity(),
                &empty_surface(),
                &registry,
                Some(todos.committed().status_presentation()),
            )
            .expect("bounded Todo status");
        let rustx_transcript::context::status::AgentStatusSectionData::Todo {
            presentation, ..
        } = &first.status.sections[0].data
        else {
            panic!("expected Todo section");
        };
        assert_eq!(presentation.active_count, MAX_TODO_STATUS_TASKS + 4);
        assert_eq!(presentation.tasks.len(), MAX_TODO_STATUS_TASKS);
        assert_eq!(presentation.omitted_count, 4);
        assert!(
            presentation
                .tasks
                .iter()
                .all(|task| task.content.len() <= MAX_TODO_STATUS_TEXT_BYTES)
        );
        assert!(render_agent_status(&first.status).len() <= GLOBAL_AGENT_STATUS_BYTE_CAP);

        let emission = &first.emissions[0];
        assert_eq!(emission.key, TODO_STATUS_EMISSION_KEY);
        assert_ne!(emission.key, emission.fingerprint);

        let changed_todos = todo_list_with(|writer| {
            writer.replace_direct(vec![TodoTask {
                content: "A materially different task".to_owned(),
                status: TodoStatus::Pending,
            }]);
        });
        let mut changed_engine = engine(todo_only_config());
        let changed = changed_engine
            .prepare_with_inputs(
                &post_tool_opportunity(),
                &empty_surface(),
                &registry,
                Some(changed_todos.committed().status_presentation()),
            )
            .expect("changed Todo state is eligible");
        assert_ne!(changed.emissions[0].fingerprint, emission.fingerprint);
    }

    #[tokio::test]
    async fn reassembly_prioritizes_new_approval_from_an_omitted_child() {
        use crate::runtime::identity::{AgentId, SubagentId};
        use rustx_transcript::context::status::DelegatedWait;
        let children = Arc::new(std::sync::Mutex::new(
            (0..9)
                .map(|i| DelegatedWork {
                    subagent_id: SubagentId::new(format!("child-{i}")),
                    agent_id: AgentId::new(format!("agent-{i}")),
                    agent: "worker".into(),
                    task_name: None,
                    waiting_for: None,
                })
                .collect::<Vec<_>>(),
        ));
        let copy = children.clone();
        let status = StatusContextContributor {
            engine: std::sync::Mutex::new(AgentStatusEngine::default()),
            background: Arc::new(Vec::new),
            todo: Arc::new(|| None),
            delegates: Arc::new(move || copy.lock().unwrap().clone()),
        };
        let snapshot = || HistorySnapshot {
            revision: rustx_session::working_set::SurfaceRevision::INITIAL,
            compaction_generation: 1,
            messages: rustx_session::working_set::selection::CanonicalSelection::default(),
        };
        let capture = || {
            let crate::context::ContextProposal::NativeUserMessage {
                message, metadata, ..
            } = status
                .after_compaction(&opportunity(), snapshot())
                .unwrap()
                .unwrap()
            else {
                panic!()
            };
            MessageBlock::User(UserMessageBlock {
                id: MessageId::new("status"),
                source: UserSource::Runtime,
                kind: InboundKind::Context(metadata),
                content: message.content,
                timestamp: None,
            })
        };
        let staged = capture();
        children.lock().unwrap()[8].waiting_for = Some(DelegatedWait::Approval);
        let refreshed = capture();
        let delegates = |m: &MessageBlock| {
            m.agent_status_metadata()
                .unwrap()
                .work
                .as_ref()
                .unwrap()
                .delegates
                .clone()
        };
        assert!(delegates(&staged).iter().all(|d| d.waiting_for.is_none()));
        assert_eq!(
            delegates(&refreshed)[0].waiting_for,
            Some(DelegatedWait::Approval)
        );
        assert!(status.status_expired(&snapshot(), &[staged]));
        assert!(!status.status_expired(&snapshot(), &[refreshed]));
        let mut input = crate::context::assembly::tests::input();
        input.surface = snapshot();
        input.restoring = true;
        input.opportunities = opportunity();
        let mut assembly = crate::context::ContextAssembly::new();
        assembly.register_status(Arc::new(status)).unwrap();
        let next = assembly
            .assemble(
                &input,
                &crate::context::assembly::NativeContextInput::default(),
                &[],
            )
            .await
            .unwrap();
        let rendered = format!(
            "{:?}",
            next.user_messages
                .iter()
                .map(|m| &m.content)
                .collect::<Vec<_>>()
        );
        assert!(
            rendered.contains("waiting for approval"),
            "reprepared compacted request lost pending approval: {rendered}"
        );
    }
}

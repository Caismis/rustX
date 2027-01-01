//! The conversation-owned logical owner and registry of subagent children
//! (Issue #60).
//!
//! The registry owns the **logical** boundary of every subagent child of
//! one conversation:
//!
//! ```text
//! ownership        (prepare/commit linearization; the durable
//!                   SubagentOwnershipCommitted event is the single commit)
//! lifecycle        (typed SubagentLifecycle; terminal publication
//!                   exactly-once through the durable compound transaction)
//! identity         (SubagentId ordinals; never a PID)
//! physical root    (one fresh spawn-incarnation namespace per child)
//! cancellation     (intent commit -> driver command -> escalation)
//! settlement       (physical outcome -> terminal candidate -> durable
//!                   result acceptance -> capacity release)
//! recovery         (ordinal reseed from the durable authority)
//! ```
//!
//! It never holds an OS process handle. It stages a [`StagedChild`], and
//! the one ownership commit moves the handle into the driver task — the
//! sole low-level process owner ([`super::process`]). The registry holds
//! only the narrow driver command handle for cancellation.
//!
//! # Two-stage start
//!
//! [`SubagentRegistry::prepare`] performs every fallible stage privately —
//! input validation, identity allocation, process spawn, version
//! handshake, runtime activation — without publishing any conversation
//! state. [`SubagentRegistry::commit`] is then the one commit/rollback
//! linearization point: a failed or cancelled commit tears the staged child
//! down completely and leaves no registry record, no capacity consumption,
//! and no durable trace. A successful commit is the point of no return:
//! the attempt's later cancellation cannot reclaim the child.
//!
//! # Durability failure posture
//!
//! A terminal publication that cannot reach the durable authority enters
//! `PublishingTerminal`, is retried on the bounded policy, and is then
//! marked abandoned with a notification-plane failure diagnostic; it can
//! never become another record, and the runtime's durability-failed state
//! bars new submissions through the ordinary path.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{DateTime, Utc};

use crate::runtime::identity::{AgentId, ConversationId, SubagentId};
use crate::runtime::inbound::ConversationInboundMailbox;
use rustx_events::runtime::interaction::InteractionRef;
use rustx_events::types::SubagentOwnershipKind;
use rustx_transcript::runtime::cancellation::CancellationSignal;
use rustx_transcript::runtime::types::{CancellationReason, DurabilityGate};
use rustx_transcript::runtime::workflow::WorkflowId;
use {
    rustx_transcript::runtime::monotonic::MonotonicClock,
    rustx_transcript::runtime::types::RuntimeClock,
};

use super::SubagentTerminalState;
use super::activity::{SubagentExecutionProfile, SubagentObservation};
use super::process::SubagentSpawnPlan;
use super::resolver::ResolvedSubagentSpec;
use super::resolver::SubagentExecutionProfileDigest;
use {super::catalog::NamedAgentDefinitionDigest, rustx_events::runtime::subagent::SubagentName};

mod agents;
mod control;
mod drain;
mod interactions;
mod jobs;
mod observation;
mod ownership_commit;
mod preparation;
mod recovery_settlement;
mod settlement;
#[cfg(test)]
mod test_hooks;
#[cfg(test)]
pub(crate) use agents::AgentWaitEvent;
pub use agents::{
    AgentControlError, AgentMessageAccepted, AgentSnapshot, AgentState, AgentWaitResult,
    DurableAgentAuthority, MAX_AGENT_LIST_LIMIT,
};
pub(crate) use agents::{AgentOperation, BoundAgentTarget};
pub(crate) use control::GuidanceTicket;
pub use control::SubagentSteerError;
pub use interactions::ChildPendingHeadProof;
pub(crate) use interactions::{InteractionPublicationAuthority, SubagentInteractionSink};
pub(crate) use observation::{AgentObservationValue, SubagentActivitySink};
pub use observation::{
    SubagentListing, SubagentObserver, SubagentPhysicalSettlement, SubagentPublication,
    SubagentSettlement, SubagentSnapshot, SubagentState,
};
pub use preparation::{
    ActivationAdmission, PreparedSubagent, SubagentAccepted, SubagentStartError,
    SubagentStartOutcome, SubagentStartSpec,
};
use rustx_events::runtime::subagent::AgentActivationOrigin;
#[cfg(test)]
use test_hooks::{AllocationTestHook, ResumeCleanupHook};
#[cfg(test)]
pub(crate) use test_hooks::{
    CancellationBoundaryHook, CommitBoundaryHook, ControlHandoffHook, GateReleaseHook,
    ResumeTestGates, SteerAcknowledgementHook, TerminalAuthorityHook,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubagentLifecycle {
    Starting,
    Stopping,
    Running,
    Cancelling,
    PublishingTerminal,
    Succeeded,
    Failed,
    TimedOut,
    LimitExceeded,
    Cancelled,
    Disconnected,
    Interrupted,
}

impl SubagentLifecycle {
    fn from_terminal(state: SubagentTerminalState, physical_settlement_proven: bool) -> Self {
        match state {
            SubagentTerminalState::Succeeded => Self::Succeeded,
            SubagentTerminalState::Failed => Self::Failed,
            SubagentTerminalState::TimedOut => Self::TimedOut,
            SubagentTerminalState::LimitExceeded => Self::LimitExceeded,
            SubagentTerminalState::Cancelled => Self::Cancelled,
            SubagentTerminalState::Interrupted if physical_settlement_proven => Self::Disconnected,
            SubagentTerminalState::Interrupted => Self::Interrupted,
        }
    }

    const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded
                | Self::Failed
                | Self::TimedOut
                | Self::LimitExceeded
                | Self::Cancelled
                | Self::Disconnected
                | Self::Interrupted
        )
    }

    const fn is_active(self) -> bool {
        !self.is_terminal()
    }
}

enum Decision {
    Accepted {
        started_at: DateTime<Utc>,
        deadline_at_millis: u64,
        committed: Box<rustx_events::types::RuntimeEventEnvelope>,
    },
    RolledBack,
    Failed(SubagentStartError),
    WaitingForGoalIdle,
}

#[derive(Debug, Clone)]
struct TerminalCandidate {
    physical_settlement_proven: bool,
    state: SubagentTerminalState,
    content: Option<String>,
    report: Option<rustx_events::runtime::subagent::ChildReport>,
    workflow_value: Option<serde_json::Value>,
    diagnostic: Option<String>,
    reason: Option<CancellationReason>,
    timestamp: DateTime<Utc>,
}

/// The parent-side terminal protocol selected for a child.
///
/// `Normal` preserves the asynchronous `subagent` intrinsic's ordinary
/// parent-inbound result publication. `WorkflowOutput` routes the child's
/// validated JSON terminal content to the `WorkflowRuntime` boundary instead;
/// it never creates a normal parent `ToolResult` or inbound transcript fact.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum SubagentTerminalMode {
    /// Publish the ordinary named-subagent result through its native path.
    #[default]
    Normal,
    /// A Workflow-owned `AgentRun`: its final reply is the result, or, with
    /// a frozen schema, the reserved `workflow_output` protocol.
    WorkflowOutput {
        /// The output contract the child Agent Loop must satisfy, when the
        /// node declares one.
        output_schema: Option<serde_json::Value>,
        /// The immutable Workflow identity owning this `AgentRun`.
        workflow_id: WorkflowId,
        /// The immutable Workflow invocation identity.
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
        /// The stable Workflow node identity owning this `AgentRun`.
        node_id: Box<rustx_transcript::runtime::workflow::WorkflowNodeInstance>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotificationState {
    None,
    Delivered,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SteerTicketPhase {
    AwaitingChildDecision,
    ChildAcceptedPendingParentCommit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SteerTicket {
    guidance_id: u64,
    phase: SteerTicketPhase,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DelegateDelivery {
    NotSent,
    Started,
    Accepted(crate::runtime::identity::MessageId),
}

struct SubagentRecord {
    execution: Option<super::process::ExecutionObservation>,
    physical_settlement_proven: bool,
    delegate_delivery: DelegateDelivery,
    parent_agent_id: AgentId,
    subagent_id: SubagentId,
    child_agent_id: AgentId,
    child_conversation_id: ConversationId,
    task_name: Option<rustx_events::runtime::subagent::AgentTaskName>,
    origin: AgentActivationOrigin,
    agent: SubagentName,
    definition_digest: NamedAgentDefinitionDigest,
    profile_digest: SubagentExecutionProfileDigest,
    ownership: SubagentOwnershipKind,
    terminal: Option<SubagentTerminalMode>,
    workspace: std::path::PathBuf,
    lifecycle: SubagentLifecycle,
    cancel_reason: Option<CancellationReason>,
    steer_tickets: Vec<SteerTicket>,
    deadline_task: Option<tokio::task::JoinHandle<()>>,
    control: Option<tokio::sync::mpsc::UnboundedSender<super::process::DriverCommand>>,
    detail: Option<Arc<str>>,
    observation: SubagentObservation,
    profile: Option<Arc<SubagentExecutionProfile>>,
    terminal_workflow_value: Option<serde_json::Value>,
    pending_terminal: Option<TerminalCandidate>,
    publication_abandoned: bool,
    notification: NotificationState,
    started_at: DateTime<Utc>,
}

impl SubagentRecord {
    fn recovered(
        parent_agent_id: AgentId,
        evidence: &rustx_session::work::SubagentEvidence,
        task_name: Option<rustx_events::runtime::subagent::AgentTaskName>,
    ) -> Result<Self, rustx_session::StoreError> {
        use rustx_session::StoreError;
        let agent = SubagentName::parse(&evidence.agent)
            .map_err(|error| StoreError::InvalidReference(error.to_string()))?;
        let definition_digest = serde_json::from_value(serde_json::Value::String(
            evidence.definition_digest.clone(),
        ))
        .map_err(|error| StoreError::InvalidReference(error.to_string()))?;
        Ok(Self {
            execution: None,
            physical_settlement_proven: false,
            delegate_delivery: DelegateDelivery::Started,
            parent_agent_id,
            subagent_id: evidence.subagent_id.clone(),
            child_agent_id: evidence.child_agent_id.clone(),
            child_conversation_id: evidence.child_conversation_id.clone(),
            task_name,
            origin: evidence.origin.clone(),
            agent,
            definition_digest,
            profile_digest: SubagentExecutionProfileDigest::from_committed_fact(
                evidence.profile_digest.clone(),
            ),
            ownership: evidence.ownership,
            terminal: None,
            workspace: evidence.workspace.clone(),
            lifecycle: SubagentLifecycle::Interrupted,
            cancel_reason: None,
            steer_tickets: Vec::new(),
            deadline_task: None,
            control: None,
            detail: None,
            observation: SubagentObservation::default(),
            profile: None,
            terminal_workflow_value: None,
            pending_terminal: None,
            publication_abandoned: false,
            notification: match evidence.ownership {
                SubagentOwnershipKind::Normal => NotificationState::Delivered,
                SubagentOwnershipKind::Workflow => NotificationState::None,
            },
            started_at: evidence.started_at,
        })
    }

    fn observation_state(&self) -> SubagentState {
        match self.lifecycle {
            SubagentLifecycle::Running => SubagentState::Running,
            SubagentLifecycle::Starting | SubagentLifecycle::Stopping => SubagentState::Stopping,
            SubagentLifecycle::Cancelling => SubagentState::Cancelling,
            SubagentLifecycle::PublishingTerminal => SubagentState::PublishingTerminal,
            SubagentLifecycle::Succeeded => SubagentState::Succeeded,
            SubagentLifecycle::Failed => SubagentState::Failed,
            SubagentLifecycle::TimedOut => SubagentState::TimedOut,
            SubagentLifecycle::LimitExceeded => SubagentState::LimitExceeded,
            SubagentLifecycle::Cancelled => SubagentState::Cancelled,
            SubagentLifecycle::Disconnected | SubagentLifecycle::Interrupted => {
                SubagentState::Interrupted
            }
        }
    }

    fn snapshot(&self) -> SubagentSnapshot {
        let state = self.observation_state();
        SubagentSnapshot {
            ownership: self.ownership,
            parent_agent_id: self.parent_agent_id.clone(),
            subagent_id: self.subagent_id.clone(),
            child_agent_id: self.child_agent_id.clone(),
            child_conversation_id: self.child_conversation_id.clone(),
            origin: self.origin.clone(),
            agent: self.agent.as_str().to_owned(),
            definition_digest: self.definition_digest.as_str().to_owned(),
            profile_digest: self.profile_digest.as_str().to_owned(),
            workspace: self.workspace.clone(),
            state,
            cancel_reason: match self.lifecycle {
                SubagentLifecycle::Cancelling | SubagentLifecycle::Cancelled => self.cancel_reason,
                _ => None,
            },
            detail: self.detail.clone(),
            observation: self.observation.clone(),
            profile: self.profile.clone(),
            settlement: SubagentSettlement {
                publication: if self.publication_abandoned {
                    SubagentPublication::Abandoned
                } else if self.lifecycle.is_terminal() {
                    SubagentPublication::Committed
                } else {
                    SubagentPublication::Pending
                },
                physical: if self.physical_settlement_proven {
                    SubagentPhysicalSettlement::Proven
                } else {
                    SubagentPhysicalSettlement::Unproven
                },
            },
            started_at: self.started_at,
        }
    }
}

struct RegistryState {
    report_files: BTreeMap<
        crate::runtime::identity::ArtifactId,
        Arc<tokio::sync::OnceCell<std::path::PathBuf>>,
    >,
    job_owners: BTreeMap<ConversationId, crate::tools::background::ConversationBackgroundRegistry>,
    job_supervision: Option<jobs::JobSupervision>,
    activity_records: std::collections::BTreeSet<usize>,
    resuming_agents: std::collections::BTreeSet<AgentId>,
    max_active: usize,
    goal_idle_committing: bool,
    capacity_waiters: BTreeMap<u64, CancellationSignal>,
    ownership_committing: BTreeMap<SubagentId, (CancellationSignal, Option<CancellationReason>)>,
    #[cfg(test)]
    capacity_wait_entered: Option<tokio::sync::oneshot::Sender<()>>,
    #[cfg(test)]
    capacity_wait_pause: Option<tokio::sync::oneshot::Receiver<()>>,
    #[cfg(test)]
    capacity_wait_finished: Option<tokio::sync::oneshot::Sender<()>>,
    next_ordinal: u64,
    next_response_id: u64,
    next_guidance_id: u64,
    #[cfg(test)]
    reported_user_input: u64,
    #[cfg(test)]
    reported_message: u64,
    agents: BTreeMap<AgentId, agents::AgentRecord>,
    agent_names: BTreeMap<rustx_events::runtime::subagent::AgentTaskName, AgentId>,
    inherited_names: std::collections::BTreeSet<rustx_events::runtime::subagent::AgentTaskName>,
    occupied_ordinals: BTreeMap<String, rangemap::RangeInclusiveSet<u64>>,
    task_name_reservations: BTreeMap<rustx_events::runtime::subagent::AgentTaskName, SubagentId>,
    agent_creation_order: std::collections::BTreeSet<(std::cmp::Reverse<u64>, AgentId)>,
    historical: Option<agents::HistoricalAgents>,
    agent_total: usize,
    agent_observation_order: BTreeMap<usize, AgentId>,
    agent_observation_index: HashMap<AgentId, (usize, u64)>,
    observation_generation: u64,
    observation_layouts: HashMap<AgentId, rustx_session::read_layout::ObservationLayoutCache>,
    recovery_pending: std::collections::BTreeSet<SubagentId>,
    recovery_watermark: u64,
    recovery_unreserved: std::collections::BTreeMap<SubagentId, ConversationId>,
    recovery_inflight: std::collections::BTreeSet<SubagentId>,
    terminal_inflight: std::collections::BTreeSet<SubagentId>,
    #[cfg(test)]
    recovery_probe_hook: Option<Box<dyn FnOnce() + Send>>,
    #[cfg(test)]
    recovery_proof_wait: std::collections::BTreeSet<SubagentId>,
    records: Vec<SubagentRecord>,
    index: HashMap<SubagentId, usize>,
    routed_interactions:
        HashMap<InteractionRef, crate::observation::interaction::ViewInteractionHeader>,
    routed_order: BTreeMap<u64, InteractionRef>,
    routed_direct: HashMap<InteractionRef, SubagentId>,
    routed_by_child: HashMap<ConversationId, BTreeMap<u64, InteractionRef>>,
    routed_generation: u64,
    next_routed_sequence: u64,
    observer: Option<Arc<dyn SubagentObserver>>,
    failure_sink: Option<Arc<dyn SubagentDurabilityFailureSink>>,
    durability_gate: Option<Arc<DurabilityGate>>,
    #[cfg(test)]
    commit_hook: Option<Arc<CommitBoundaryHook>>,
    #[cfg(test)]
    control_handoff_hook: Option<Arc<ControlHandoffHook>>,
    #[cfg(test)]
    seal_boundary_hook: Option<Arc<CommitBoundaryHook>>,
    #[cfg(test)]
    gate_release_hook: Option<Arc<GateReleaseHook>>,
    #[cfg(test)]
    cancellation_boundary_hook: Option<Arc<CancellationBoundaryHook>>,
    #[cfg(test)]
    terminal_authority_hook: Option<Arc<TerminalAuthorityHook>>,
    #[cfg(test)]
    steer_acknowledgement_hook: Option<Arc<SteerAcknowledgementHook>>,
    #[cfg(test)]
    deadline_completion: HashMap<SubagentId, tokio::sync::oneshot::Sender<()>>,
    #[cfg(test)]
    staged_overrides: std::collections::VecDeque<super::process::StagedChild>,
    #[cfg(test)]
    prepared_policies: Vec<rustx_events::runtime::subagent::InheritedExecutionPolicy>,
    /// Signals the production allocation attempt; substitutes only process
    /// staging AFTER the real identity/incarnation reservation has completed.
    #[cfg(test)]
    allocation_test_hook: Option<AllocationTestHook>,
    #[cfg(test)]
    allocation_failure: Option<super::process::SpawnError>,
    #[cfg(test)]
    allocation_attempts: usize,
    #[cfg(test)]
    resume_test_gates: Option<ResumeTestGates>,
    #[cfg(test)]
    resume_owner_abort: Option<tokio::task::AbortHandle>,
    #[cfg(test)]
    reserved_commit_hook: Option<Arc<CommitBoundaryHook>>,
    #[cfg(test)]
    resume_cleanup_hook: Option<ResumeCleanupHook>,
    #[cfg(test)]
    authority_install_hook: Option<Arc<CommitBoundaryHook>>,
    #[cfg(test)]
    resume_preflight_hook: Option<Arc<CommitBoundaryHook>>,
}

/// The durability-failure reporting seam of the subagent plane.
pub trait SubagentDurabilityFailureSink: Send + Sync {
    /// A terminal publication could not reach the durable authority.
    fn terminal_publication_failed(&self, subagent_id: &SubagentId, diagnostic: &str);
}

/// The composition inputs of the registry.
#[derive(Clone)]
pub struct SubagentRegistryConfig {
    /// The owning conversation identity.
    pub conversation_id: ConversationId,
    /// The parent (delegating) agent identity.
    pub agent_id: AgentId,
    /// The conversation inbound mailbox (durable authority).
    pub mailbox: ConversationInboundMailbox,
    /// The runtime clock.
    pub clock: Arc<dyn RuntimeClock>,
    /// The monotonic clock used only for whole-child execution deadlines.
    /// The timer is created after ownership commits; this clock is separate
    /// from the UTC timestamp clock used by durable events.
    pub monotonic_clock: Arc<dyn MonotonicClock>,
    /// The process spawn plan.
    pub spawn: SubagentSpawnPlan,
    /// The invoking Session's authorized execution workspace binding. Every
    /// new child receives it; a durable Agent freezes it at creation and
    /// keeps it across activations. It is never a runtime-owned resource:
    /// no child allocates, settles or disposes it.
    pub workspace: std::path::PathBuf,
    /// The per-conversation concurrency bound.
    pub max_active: usize,
}

/// The sole logical owner and registry of a conversation's subagent
/// children.
///
/// Cheaply cloneable: every clone shares the one registry state, the same
/// contract as the background registry.
pub struct SubagentRegistry {
    terminal_grants: Arc<Mutex<Option<jobs::TerminalGrants>>>,
    resume_activity: Arc<std::sync::atomic::AtomicUsize>,
    recovery_reconciliation: tokio::sync::watch::Sender<bool>,
    config: SubagentRegistryConfig,
    pub(crate) hooks: Option<Arc<crate::runtime::hooks::lifecycle::LifecycleHooks>>,
    pub(super) execution_scope:
        Option<crate::local_runtime::session_runtime_manager::SessionExecutionScope>,
    identities: Arc<dyn crate::runtime::identity::UuidV7Generator>,
    state: Arc<Mutex<RegistryState>>,
    state_version: tokio::sync::watch::Sender<u64>,
    #[cfg(test)]
    pub(crate) interaction_published: Arc<tokio::sync::Notify>,
    /// An early root session view human-provider availability hint. Each
    /// child driver receives a reliable subscription for fast fail-closed
    /// behavior, but the publication authority below remains the admission
    /// decision and is not inferred from this cached value.
    provider_available: tokio::sync::watch::Sender<bool>,
    publication_authority: Arc<Mutex<Option<Arc<dyn InteractionPublicationAuthority>>>>,
    upstream_interactions:
        Arc<Mutex<Option<Arc<dyn crate::runtime::interaction::InteractionRoute>>>>,
}

impl Clone for SubagentRegistry {
    fn clone(&self) -> Self {
        self.clone_for_task()
    }
}

impl SubagentRegistry {
    /// Creates the registry for one conversation.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn new(config: SubagentRegistryConfig) -> Self {
        let max_active = config.max_active;
        Self {
            recovery_reconciliation: tokio::sync::watch::Sender::new(true),
            config,
            terminal_grants: Arc::default(),
            hooks: None,
            execution_scope: None,
            identities: Arc::new(crate::runtime::identity::SystemUuidV7Generator),
            state: Arc::new(Mutex::new(RegistryState {
                max_active,
                report_files: BTreeMap::new(),
                job_owners: BTreeMap::new(),
                job_supervision: None,
                goal_idle_committing: false,
                capacity_waiters: BTreeMap::new(),
                ownership_committing: BTreeMap::new(),
                #[cfg(test)]
                capacity_wait_entered: None,
                #[cfg(test)]
                capacity_wait_pause: None,
                #[cfg(test)]
                capacity_wait_finished: None,
                next_ordinal: 1,
                next_response_id: 1,
                next_guidance_id: 1,
                #[cfg(test)]
                reported_user_input: 0,
                #[cfg(test)]
                reported_message: 0,
                activity_records: std::collections::BTreeSet::new(),
                resuming_agents: std::collections::BTreeSet::new(),
                agents: BTreeMap::new(),
                agent_names: BTreeMap::new(),
                inherited_names: std::collections::BTreeSet::new(),
                occupied_ordinals: BTreeMap::new(),
                task_name_reservations: BTreeMap::new(),
                agent_creation_order: std::collections::BTreeSet::new(),
                historical: None,
                agent_total: 0,
                agent_observation_order: BTreeMap::new(),
                agent_observation_index: HashMap::new(),
                observation_generation: 0,
                observation_layouts: HashMap::new(),
                recovery_pending: std::collections::BTreeSet::new(),
                recovery_watermark: 0,
                recovery_unreserved: std::collections::BTreeMap::new(),
                recovery_inflight: std::collections::BTreeSet::new(),
                terminal_inflight: std::collections::BTreeSet::new(),
                #[cfg(test)]
                recovery_probe_hook: None,
                #[cfg(test)]
                recovery_proof_wait: std::collections::BTreeSet::new(),
                records: Vec::new(),
                index: HashMap::new(),
                routed_interactions: HashMap::new(),
                routed_order: BTreeMap::new(),
                routed_direct: HashMap::new(),
                routed_by_child: HashMap::new(),
                routed_generation: 0,
                next_routed_sequence: 0,
                observer: None,
                failure_sink: None,
                durability_gate: None,
                #[cfg(test)]
                commit_hook: None,
                #[cfg(test)]
                control_handoff_hook: None,
                #[cfg(test)]
                seal_boundary_hook: None,
                #[cfg(test)]
                gate_release_hook: None,
                #[cfg(test)]
                cancellation_boundary_hook: None,
                #[cfg(test)]
                terminal_authority_hook: None,
                #[cfg(test)]
                steer_acknowledgement_hook: None,
                #[cfg(test)]
                deadline_completion: HashMap::new(),
                #[cfg(test)]
                staged_overrides: std::collections::VecDeque::new(),
                #[cfg(test)]
                prepared_policies: Vec::new(),
                #[cfg(test)]
                allocation_test_hook: None,
                #[cfg(test)]
                allocation_failure: None,
                #[cfg(test)]
                allocation_attempts: 0,
                #[cfg(test)]
                resume_test_gates: None,
                #[cfg(test)]
                resume_owner_abort: None,
                #[cfg(test)]
                reserved_commit_hook: None,
                #[cfg(test)]
                resume_cleanup_hook: None,
                #[cfg(test)]
                authority_install_hook: None,
                #[cfg(test)]
                resume_preflight_hook: None,
            })),
            resume_activity: Arc::default(),
            state_version: tokio::sync::watch::Sender::new(0),
            #[cfg(test)]
            interaction_published: Arc::new(tokio::sync::Notify::new()),
            provider_available: tokio::sync::watch::channel(false).0,
            publication_authority: Arc::new(Mutex::new(None)),
            upstream_interactions: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn install_durability_gate(&self, gate: Arc<DurabilityGate>) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.durability_gate = Some(gate);
    }

    /// Supplies allocation independently of ordering, including deterministic
    /// collision generators at the real preparation boundary.
    #[must_use]
    pub fn with_identity_generator(
        mut self,
        identities: Arc<dyn crate::runtime::identity::UuidV7Generator>,
    ) -> Self {
        self.identities = identities;
        self
    }

    #[must_use]
    pub(crate) fn conversation_id(&self) -> &ConversationId {
        &self.config.conversation_id
    }

    #[must_use]
    pub(crate) fn parent_agent_id(&self) -> &AgentId {
        &self.config.agent_id
    }

    #[must_use]
    pub(crate) fn shares_mailbox_domain(&self, other: &ConversationInboundMailbox) -> bool {
        self.config.mailbox.shares_domain_with(other)
    }

    pub(crate) fn publish_configuration(
        &self,
        config: &crate::local_runtime::config::CurrentRuntimeConfig,
    ) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.max_active = config.subagents.max_concurrent;
        self.state_version.send_modify(|version| *version += 1);
    }

    pub(crate) fn configuration_busy(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        !state.capacity_waiters.is_empty()
            || state
                .unresolved()
                .any(|record| record.lifecycle.is_active())
    }

    #[must_use]
    pub(crate) fn is_pristine(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.records.is_empty()
            && state.ownership_committing.is_empty()
            && state.job_owners.is_empty()
    }

    /// Reseeds the ordinal sequence from the durable authority during
    /// startup recovery, so a recovered conversation never reissues an
    /// ordinal that already entered durable authority.
    pub fn restore_sequence_watermark(&self, highest_ordinal: u64) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.next_ordinal = state.next_ordinal.max(highest_ordinal + 1);
    }

    pub(crate) fn install_observer_and_agent_snapshots(
        &self,
        observer: Arc<dyn SubagentObserver>,
    ) -> (
        Vec<(AgentSnapshot, SubagentSnapshot)>,
        crate::runtime::identity::ObservationCollectionCut,
    ) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let snapshots: Vec<_> = state
            .agent_observation_order
            .values()
            .rev()
            .take(32)
            .filter_map(|id| {
                let agent = Self::agent_snapshot_locked(&state, id)?;
                let activation =
                    state.records[*state.index.get(&agent.latest_activation)?].snapshot();
                Some((agent, activation))
            })
            .collect();
        let cut = Self::observation_cut_locked(&state);
        for (ordinal, (agent, activation)) in snapshots.iter().enumerate() {
            observer.on_snapshot(Some(agent), activation, cut, Some(ordinal as u64));
        }
        for record in state.records.iter().rev().take(32) {
            if record.ownership == SubagentOwnershipKind::Workflow {
                observer.on_snapshot(None, &record.snapshot(), cut, None);
            }
        }
        observer.on_interaction_head(&Self::pending_interaction_head_locked(&state));
        state.observer = Some(observer);
        (snapshots, cut)
    }

    /// Installs the durability-failure sink.
    pub fn install_failure_sink(&self, sink: Arc<dyn SubagentDurabilityFailureSink>) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.failure_sink = Some(sink);
    }

    pub(crate) fn with_execution_scope(
        mut self,
        scope: Option<crate::local_runtime::session_runtime_manager::SessionExecutionScope>,
    ) -> Self {
        self.execution_scope = scope;
        self
    }

    fn clone_for_task(&self) -> Self {
        Self {
            recovery_reconciliation: self.recovery_reconciliation.clone(),
            config: self.config.clone(),
            terminal_grants: self.terminal_grants.clone(),
            hooks: self.hooks.clone(),
            execution_scope: self.execution_scope.clone(),
            identities: Arc::clone(&self.identities),
            state: Arc::clone(&self.state),
            resume_activity: self.resume_activity.clone(),
            state_version: self.state_version.clone(),
            #[cfg(test)]
            interaction_published: Arc::clone(&self.interaction_published),
            provider_available: self.provider_available.clone(),
            publication_authority: Arc::clone(&self.publication_authority),
            upstream_interactions: Arc::clone(&self.upstream_interactions),
        }
    }
}

#[cfg(test)]
mod tests;

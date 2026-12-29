use super::{
    AgentId, CancellationReason, CancellationSignal, ConversationId, GuidanceTicket, PoisonError,
    RegistryState, ResolvedSubagentSpec, SubagentExecutionProfile, SubagentId, SubagentLifecycle,
    SubagentObservation, SubagentRecord, SubagentRegistry, SubagentSnapshot, SubagentStartError,
    SubagentStartOutcome, SubagentStartSpec, SubagentSteerError, SubagentTerminalMode,
};
use crate::runtime::subagent::catalog::AgentTaskName;
#[cfg(test)]
mod wait;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::sync::Arc;
#[cfg(test)]
pub(crate) use wait::AgentWaitEvent;

/// Default bound for internal diagnostic reads.
pub const MAX_AGENT_LIST_LIMIT: usize = 64;

/// Immutable Agent-lifetime executable authority. The entire value is captured
/// in private conversation storage, never serialized into Event Journal facts.
///
/// Approval mode is not durable Agent authority: each Activation freezes the
/// caller's mode at admission time (Issue #544).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DurableAgentAuthority {
    /// Immutable task label, independent of the named execution profile.
    pub title: Arc<str>,
    pub resolved: ResolvedSubagentSpec,
    pub execution_policy: super::super::InheritedExecutionPolicy,
}

pub(super) struct AgentRecord {
    pub authority: Arc<DurableAgentAuthority>,
    /// The Session execution binding frozen when this Agent was created.
    /// Every later activation runs in exactly this directory; resume never
    /// re-resolves it, substitutes a default workspace or falls back to CWD.
    pub workspace: std::path::PathBuf,
    pub conversation_id: ConversationId,
    /// The task name bound to this Agent for the Session lifetime.
    pub task_name: AgentTaskName,
    pub latest_activation: SubagentId,
    pub resuming: Option<ResumeReservation>,
}

impl AgentRecord {
    /// One fail-closed admission predicate over the existing native owners:
    ///
    /// ```text
    /// awaiting physical proof  any exact activation or unreserved allocation
    ///                          of this Agent still in recovery_pending
    /// publication failure      the latest activation abandoned its canonical
    ///                          terminal publication
    /// physical settlement      a logical terminal without native proof
    /// admission failure        a reservation whose rollback was not proven
    /// ```
    ///
    /// Each fact is released only by its own owner: a proof removes exactly
    /// one activation from recovery, so a late proof for activation N can
    /// never release activation N+1, and no proof clears an abandoned
    /// publication or a failed admission.
    fn unavailable(&self, activation: &SubagentRecord, awaiting_physical_proof: bool) -> bool {
        self.unavailable_for_wait(activation, awaiting_physical_proof)
            || (activation.lifecycle == SubagentLifecycle::Running
                && activation
                    .control
                    .as_ref()
                    .is_some_and(tokio::sync::mpsc::UnboundedSender::is_closed))
    }

    // The driver drops its receiver before the registry publishes its result.
    // A waiter needs the settlement decision even after commands stop flowing.
    fn unavailable_for_wait(
        &self,
        activation: &SubagentRecord,
        awaiting_physical_proof: bool,
    ) -> bool {
        (self.resuming.is_none() && activation.lifecycle.is_terminal() && awaiting_physical_proof)
            || activation.lifecycle == SubagentLifecycle::Disconnected
            || (activation.lifecycle == SubagentLifecycle::Running && activation.control.is_none())
            || activation.publication_abandoned
            || (activation.lifecycle.is_terminal() && !activation.physical_settlement_proven)
            || self.resuming.as_ref().is_some_and(|reservation| {
                matches!(
                    *reservation.completion.borrow(),
                    AdmissionSettlement::Failed
                )
            })
    }

    pub(super) fn finish_resume(&mut self, activation_id: &SubagentId) {
        if self
            .resuming
            .as_ref()
            .is_some_and(|reservation| &reservation.activation_id == activation_id)
        {
            self.resuming = None;
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum AgentOperation {
    Message,
    Wait,
    Interrupt,
}
#[derive(Clone, Copy)]
enum ActivationSelection {
    Wait,
    InterruptIntent,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum AdmissionSettlement {
    Pending,
    Committed,
    RolledBack,
    Failed,
}
#[derive(Debug, Clone)]
pub(crate) struct BoundAgentTarget {
    pub(crate) agent: AgentId,
    capture: Option<CapturedAgentActivation>,
    selected_state: AgentState,
}

impl BoundAgentTarget {
    pub(crate) fn activation(&self) -> Option<&SubagentId> {
        self.capture.as_ref()?.id.as_ref()
    }
}

impl PartialEq for BoundAgentTarget {
    fn eq(&self, other: &Self) -> bool {
        self.agent == other.agent
            && self.selected_state == other.selected_state
            && self.capture.as_ref().map(|c| &c.id) == other.capture.as_ref().map(|c| &c.id)
    }
}

#[derive(Debug, Clone)]
struct CapturedAgentActivation {
    id: Option<SubagentId>,
    admission: Option<tokio::sync::watch::Receiver<AdmissionSettlement>>,
}

pub(super) struct ResumeReservation {
    pub activation_id: SubagentId,
    /// Public identity is withheld until its durable allocation is installed.
    pub identity_persisted: bool,
    pub origin: super::super::AgentActivationOrigin,
    pub cancellation: CancellationSignal,
    pub completion: tokio::sync::watch::Sender<AdmissionSettlement>,
}

pub(super) struct ResumeIdentity {
    pub activation_id: SubagentId,
    /// The Agent's frozen Session execution binding.
    pub workspace: std::path::PathBuf,
    pub agent_id: AgentId,
    pub conversation_id: ConversationId,
    pub physical_owner:
        Option<std::sync::Arc<super::super::physical_recovery::ParentPhysicalLease>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Admitting,
    Active,
    Stopping,
    Inactive,
    /// No autonomous activation transition can restore availability.
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentSnapshot {
    pub title: Arc<str>,
    pub agent_id: AgentId,
    /// The model-facing task name, unique among the parent's Agents.
    pub task_name: AgentTaskName,
    pub conversation_id: ConversationId,
    pub parent_agent_id: AgentId,
    pub agent: String,
    pub state: AgentState,
    /// The durable current/reserved activation. Admitting can temporarily have
    /// None while internal arbitration precedes durable identity allocation.
    pub current_activation: Option<SubagentId>,
    pub latest_activation: SubagentId,
    pub observation: SubagentObservation,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentMessageAccepted {
    pub agent_id: AgentId,
    pub message_id: crate::runtime::identity::MessageId,
    pub activation_id: SubagentId,
    pub resumed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentListing {
    pub agents: Vec<(AgentSnapshot, SubagentSnapshot)>,
    /// Number of identities visible at this read.
    pub matched: usize,
}

impl RegistryState {
    pub(super) fn task_name_taken(&self, name: &AgentTaskName) -> bool {
        self.inherited_names.contains(name)
            || self.agent_names.contains_key(name)
            || self.task_name_reservations.contains_key(name)
    }

    fn ordinal(name: &AgentTaskName) -> Option<(&str, u64)> {
        let (prefix, suffix) = name.as_str().rsplit_once('_')?;
        if suffix.starts_with('0') {
            return None;
        }
        Some((prefix, suffix.parse().ok()?))
    }

    fn occupy_name(&mut self, name: &AgentTaskName) {
        if let Some((prefix, n)) = Self::ordinal(name) {
            self.occupied_ordinals
                .entry(prefix.to_owned())
                .or_default()
                .insert(n..=n);
        }
    }

    pub(super) fn release_name(&mut self, name: &AgentTaskName) {
        self.task_name_reservations.remove(name);
        if let Some((prefix, n)) = Self::ordinal(name) {
            let ranges = self
                .occupied_ordinals
                .get_mut(prefix)
                .expect("reserved ordinal");
            ranges.remove(n..=n);
            if ranges.is_empty() {
                self.occupied_ordinals.remove(prefix);
            }
        }
    }

    fn default_name(
        &self,
        profile: &super::SubagentName,
    ) -> Result<AgentTaskName, SubagentStartError> {
        let mut next = 1_u64;
        loop {
            let name = AgentTaskName::fallback(profile, next);
            let (prefix, _) = Self::ordinal(&name).expect("generated numeric suffix");
            let Some(range) = self
                .occupied_ordinals
                .get(prefix)
                .and_then(|ranges| ranges.get(&next))
            else {
                return Ok(name);
            };
            let boundary = 10_u64.checked_pow(next.ilog10() + 1);
            next = match (range.end().checked_add(1), boundary) {
                (Some(free), Some(limit)) => free.min(limit),
                (Some(free), None) => free,
                (None, Some(limit)) => limit,
                (None, None) => return Err(SubagentStartError::NameConflict { name }),
            };
        }
    }

    pub(super) fn reserve_task_name(
        &mut self,
        requested: Option<&AgentTaskName>,
        profile: &super::SubagentName,
        activation: &SubagentId,
    ) -> Result<AgentTaskName, SubagentStartError> {
        let name = match requested {
            Some(name) if self.task_name_taken(name) => {
                return Err(SubagentStartError::NameConflict { name: name.clone() });
            }
            Some(name) => name.clone(),
            None => self.default_name(profile)?,
        };
        self.occupy_name(&name);
        self.task_name_reservations
            .insert(name.clone(), activation.clone());
        Ok(name)
    }

    pub(super) fn index_agent_creation(&mut self, id: &AgentId, sequence: u64) {
        let ordinal = self.agent_observation_order.len();
        self.agent_observation_index.insert(id.clone(), ordinal);
        self.agent_observation_order.push(id.clone());
        self.observation_layouts.insert(id.clone(), Arc::default());
        self.agent_creation_order
            .insert((Reverse(sequence), id.clone()));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentWaitResult {
    pub agent_id: AgentId,
    pub activation_id: Option<SubagentId>,
    pub outcome: Option<SubagentSnapshot>,
}

#[derive(Debug, thiserror::Error)]
pub enum AgentControlError {
    #[error("unknown Agent in this conversation: {0}")]
    Unknown(AgentId),
    /// The model-supplied address names no Agent of this caller.
    #[error("unknown Agent {0}; call agent__list for valid agent_id values")]
    UnknownName(String),
    #[error("Agent is stopping or admitting an activation; retry after settlement")]
    Stopping,
    #[error("{0}")]
    Message(SubagentSteerError),
    #[error("{0}")]
    Start(SubagentStartError),
    #[error(
        "Agent is unavailable: control, physical settlement, publication, or admission requires repair"
    )]
    Settlement,
    #[error("input delivery did not start; no input was delivered")]
    NotDelivered,
    #[error("child input acceptance was not acknowledged; delivery is unknown")]
    DeliveryUnknown,
    #[error("activation admission task failed: {0}")]
    Admission(String),
}

fn stale() -> AgentControlError {
    AgentControlError::Admission("stale_activation: refresh with agent__list".into())
}

fn one_shot() -> AgentControlError {
    AgentControlError::Admission(
        "one-shot Agent cannot receive follow-ups. Start a new task.".into(),
    )
}

impl SubagentRegistry {
    pub(crate) async fn wait_for_agent_state(
        &self,
        id: &AgentId,
        predicate: impl Fn(AgentState) -> bool,
    ) -> Option<AgentSnapshot> {
        let mut changes = self.state_version.subscribe();
        loop {
            changes.borrow_and_update();
            let snapshot = self.agent_snapshot(id)?;
            if predicate(snapshot.state) {
                return Some(snapshot);
            }
            if changes.changed().await.is_err() {
                return None;
            }
        }
    }

    pub(crate) fn agent_artifact_root(&self) -> std::path::PathBuf {
        crate::tools::artifacts::ArtifactStore::session_root(&super::super::session_store_path(
            self.config.spawn.product_root.root(),
            &self.config.spawn.session_id,
        ))
    }
    pub(crate) fn agent_workspace(&self, id: &AgentId) -> Option<std::path::PathBuf> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state
            .agents
            .get(id)
            .map(|agent| agent.workspace.clone())
            .or_else(|| {
                state
                    .records
                    .iter()
                    .find(|record| {
                        record.ownership == crate::events::types::SubagentOwnershipKind::Workflow
                            && record.child_agent_id == *id
                    })
                    .map(|record| record.workspace.clone())
            })
    }
    pub(crate) fn interaction_inspection_source(
        &self,
        interaction: &crate::runtime::interaction::InteractionRef,
    ) -> Option<(
        std::path::PathBuf,
        crate::runtime::identity::ConversationId,
        crate::runtime::identity::SubagentId,
    )> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let activation = state.routed_direct.get(interaction)?;
        let record = &state.records[*state.index.get(activation)?];
        if !record.lifecycle.is_active()
            || record.publication_abandoned
            || !state.routed_interactions.contains_key(interaction)
        {
            return None;
        }
        Some((
            super::super::child_conversation_inspection_socket_path(
                self.config.spawn.product_root.root(),
                &record.child_conversation_id,
            ),
            record.child_conversation_id.clone(),
            activation.clone(),
        ))
    }

    pub(crate) fn agent_inspection_path(&self, id: &AgentId) -> Option<std::path::PathBuf> {
        let conversation_id = self
            .agent_snapshot(id)
            .map(|agent| agent.conversation_id)
            .or_else(|| {
                self.workflow_inspection_snapshot(id)
                    .map(|child| child.child_conversation_id)
            })?;
        Some(super::super::child_conversation_inspection_socket_path(
            self.config.spawn.product_root.root(),
            &conversation_id,
        ))
    }

    pub(super) fn agent_state_locked(state: &RegistryState, id: &AgentId) -> Option<AgentState> {
        let agent = state.agents.get(id)?;
        let activation = &state.records[*state.index.get(&agent.latest_activation)?];
        let lifecycle = if agent.unavailable(activation, state.has_recovery_obligation_for(id)) {
            AgentState::Unavailable
        } else if agent.resuming.is_some() {
            AgentState::Admitting
        } else {
            match activation.lifecycle {
                SubagentLifecycle::Running => AgentState::Active,
                SubagentLifecycle::Starting => AgentState::Admitting,
                lifecycle if lifecycle.is_terminal() && activation.physical_settlement_proven => {
                    AgentState::Inactive
                }
                _ => AgentState::Stopping,
            }
        };
        Some(lifecycle)
    }
    pub(super) fn agent_snapshot_locked(
        state: &RegistryState,
        id: &AgentId,
    ) -> Option<AgentSnapshot> {
        let agent = state.agents.get(id)?;
        let activation = &state.records[*state.index.get(&agent.latest_activation)?];
        let lifecycle = Self::agent_state_locked(state, id)?;
        Some(AgentSnapshot {
            title: agent.authority.title.clone(),
            agent_id: id.clone(),
            task_name: agent.task_name.clone(),
            conversation_id: agent.conversation_id.clone(),
            parent_agent_id: activation.parent_agent_id.clone(),
            agent: activation.agent.as_str().to_owned(),
            state: lifecycle,
            current_activation: agent
                .resuming
                .as_ref()
                .filter(|r| r.identity_persisted)
                .map(|r| r.activation_id.clone())
                .or_else(|| {
                    (!activation.lifecycle.is_terminal() || !activation.physical_settlement_proven)
                        .then(|| agent.latest_activation.clone())
                }),
            latest_activation: agent.latest_activation.clone(),
            observation: activation.observation.clone(),
        })
    }

    /// Resolves a model-supplied Agent address (`reviewer` or
    /// `/root/reviewer`) to the canonical identity it is bound to.
    ///
    /// # Errors
    ///
    /// Returns [`AgentControlError::UnknownName`] for a malformed address or
    /// a name no Agent of this caller owns.
    pub fn resolve_agent(&self, address: &str) -> Result<AgentId, AgentControlError> {
        let unknown = || AgentControlError::UnknownName(address.to_owned());
        let name = AgentTaskName::resolve_address(address).map_err(|_| unknown())?;
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .agent_names
            .get(&name)
            .cloned()
            .ok_or_else(unknown)
    }

    /// The task name a durable Agent is bound to.
    #[must_use]
    pub fn agent_task_name(&self, id: &AgentId) -> Option<AgentTaskName> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .agents
            .get(id)
            .map(|agent| agent.task_name.clone())
    }

    /// The short model-facing reference of one activation of this parent.
    #[must_use]
    pub fn activation_ref(&self, id: &SubagentId) -> String {
        id.activation_ref(&self.config.conversation_id)
    }

    pub fn agent_snapshot(&self, id: &AgentId) -> Option<AgentSnapshot> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        Self::agent_snapshot_locked(&state, id)
    }

    /// One authoritative read boundary for domain state and activation facts.
    pub fn agent_snapshot_with_activation(
        &self,
        id: &AgentId,
    ) -> Option<(AgentSnapshot, SubagentSnapshot)> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let agent = Self::agent_snapshot_locked(&state, id)?;
        let activation = state.records[*state.index.get(&agent.latest_activation)?].snapshot();
        Some((agent, activation))
    }

    pub(crate) fn workflow_inspection_snapshot(&self, id: &AgentId) -> Option<SubagentSnapshot> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state
            .records
            .iter()
            .find(|record| {
                record.ownership == crate::events::types::SubagentOwnershipKind::Workflow
                    && record.child_agent_id == *id
            })
            .map(SubagentRecord::snapshot)
    }

    pub(crate) fn execution_started_at(
        &self,
        id: &SubagentId,
    ) -> Option<chrono::DateTime<chrono::Utc>> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let record = &state.records[*state.index.get(id)?];
        record
            .execution
            .as_ref()?
            .running()
            .then_some(record.started_at)
    }

    pub(crate) fn has_running_delegates(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.records.iter().any(|record| {
            record.ownership == crate::events::types::SubagentOwnershipKind::Normal
                && record.lifecycle.is_active()
        })
    }

    /// Snapshot durable identities and their latest activations under one lock.
    /// A zero limit requests the count alone.
    ///
    /// # Panics
    /// Panics if an Agent has no latest activation in the registry.
    #[must_use]
    pub fn list_agents(&self, limit: usize) -> AgentListing {
        self.agent_page(None, true, limit)
    }

    pub(crate) fn agent_page(
        &self,
        before: Option<u64>,
        archived: bool,
        limit: usize,
    ) -> AgentListing {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let agents = state
            .agent_creation_order
            .iter()
            .filter(|(Reverse(sequence), id)| {
                let latest = &state.agents[id].latest_activation;
                let record = &state.records[state.index[latest]];
                before.is_none_or(|cursor| *sequence < cursor)
                    && (archived
                        || !(record.origin.once()
                            && record.lifecycle.is_terminal()
                            && record.physical_settlement_proven))
            })
            .take(limit)
            .map(|(_, id)| {
                let agent = Self::agent_snapshot_locked(&state, id)
                    .expect("Agent owns its latest activation");
                let activation = state.records[state.index[&agent.latest_activation]].snapshot();
                (agent, activation)
            })
            .collect();
        AgentListing {
            agents,
            matched: state.agents.len(),
        }
    }

    pub(crate) fn agent_cursor(&self, id: &AgentId) -> Option<u64> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .agent_creation_order
            .iter()
            .find(|(_, agent)| agent == id)
            .map(|(Reverse(seq), _)| *seq)
    }

    pub(crate) fn agent_background_job_ids(
        &self,
        activation: &SubagentId,
    ) -> Result<Vec<crate::runtime::identity::JobId>, AgentControlError> {
        use crate::durable::JournalStore;
        let store = self
            .transcript_store(activation)
            .map_err(|_| AgentControlError::Settlement)?;
        let frontier = store
            .recovery_frontier()
            .map_err(|_| AgentControlError::Settlement)?;
        {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let record = &state.records[state.index[activation]];
            if &state.agents[&record.child_agent_id].latest_activation != activation {
                return Ok(Vec::new());
            }
        }
        let mut jobs: Vec<_> = frontier
            .background
            .into_values()
            .map(|job| job.job_id)
            .collect();
        jobs.sort_unstable();
        Ok(jobs)
    }

    async fn wait_for_input_acceptance(
        &self,
        activation: &SubagentId,
    ) -> Result<crate::runtime::identity::MessageId, AgentControlError> {
        let mut changes = self.state_version.subscribe();
        loop {
            changes.borrow_and_update();
            {
                let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                let record = &state.records[*state
                    .index
                    .get(activation)
                    .ok_or(AgentControlError::Settlement)?];
                if let super::DelegateDelivery::Accepted(message_id) = &record.delegate_delivery {
                    return Ok(message_id.clone());
                }
                if record.lifecycle.is_terminal() || record.publication_abandoned {
                    return Err(
                        if record.delegate_delivery == super::DelegateDelivery::Started {
                            AgentControlError::DeliveryUnknown
                        } else {
                            AgentControlError::NotDelivered
                        },
                    );
                }
            }
            changes
                .changed()
                .await
                .map_err(|_| AgentControlError::Settlement)?;
        }
    }

    #[cfg(test)]
    pub(crate) fn bind_agent(
        &self,
        address: &str,
        operation: AgentOperation,
    ) -> Result<BoundAgentTarget, AgentControlError> {
        self.bind_activation(address, operation, None, false)
    }

    pub(crate) fn bind_activation(
        &self,
        address: &str,
        operation: AgentOperation,
        requested: Option<&str>,
        wait: bool,
    ) -> Result<BoundAgentTarget, AgentControlError> {
        let agent = self.resolve_agent(address)?;
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let selected_state =
            Self::agent_state_locked(&state, &agent).ok_or(AgentControlError::Settlement)?;
        let owner = &state.agents[&agent];
        let latest = &owner.latest_activation;
        let activation = match requested {
            None => latest.clone(),
            Some(value) if value == self.activation_ref(latest) => latest.clone(),
            Some(value) if matches!(operation, AgentOperation::Wait) => {
                let ordinal = value
                    .strip_prefix('a')
                    .and_then(|s| s.parse::<u64>().ok())
                    .ok_or_else(stale)?;
                let id = SubagentId::for_conversation(&self.config.conversation_id, ordinal);
                if self.activation_ref(&id) != value
                    || state
                        .index
                        .get(&id)
                        .is_none_or(|i| state.records[*i].child_agent_id != agent)
                {
                    return Err(stale());
                }
                id
            }
            _ => return Err(stale()),
        };
        if matches!(operation, AgentOperation::Message) {
            if state.records[state.index[latest]].origin.once() {
                return Err(one_shot());
            }
            match selected_state {
                AgentState::Active if wait => {
                    return Err(AgentControlError::Admission(
                        "already_running: omit wait to send guidance".into(),
                    ));
                }
                AgentState::Admitting | AgentState::Stopping => {
                    return Err(AgentControlError::Stopping);
                }
                AgentState::Unavailable => return Err(AgentControlError::Settlement),
                _ => {}
            }
        }
        if owner.resuming.is_some()
            && (requested.is_none() || !matches!(operation, AgentOperation::Wait))
        {
            return Err(AgentControlError::Stopping);
        }
        Ok(BoundAgentTarget {
            agent,
            selected_state,
            capture: Some(CapturedAgentActivation {
                id: Some(activation),
                admission: None,
            }),
        })
    }

    pub(crate) async fn wait_for_report(
        &self,
        id: &SubagentId,
        timeout: std::time::Duration,
    ) -> Result<(), crate::durable::wait::DeliveryState> {
        use crate::durable::wait::DeliveryState;
        use crate::message::types::{InboundKind, UserSource};
        use rustx_types::message::types::ProducerTrigger;
        let mut inbox = self.config.mailbox.subscribe_pending();
        let input = async {
            loop {
                inbox.borrow_and_update();
                let batch = self
                    .config
                    .mailbox
                    .select_pending_batch()
                    .map_err(|_| DeliveryState::Expired)?;
                if batch.is_some_and(|batch| {
                    batch.items.iter().any(|item| {
                        item.message.source == UserSource::Human
                            && matches!(
                                item.message.kind,
                                InboundKind::Message | InboundKind::QueuedMessage
                            )
                            && !item.delivery.as_ref().is_some_and(|delivery| {
                                delivery.trigger == ProducerTrigger::ScheduledPrompt
                            })
                    })
                }) {
                    return Err(DeliveryState::UserInput);
                }
                inbox.changed().await.map_err(|_| DeliveryState::Expired)?;
            }
        };
        tokio::select! {
            biased;
            settled = self.wait_until_settled(id) => settled.filter(SubagentSnapshot::is_settled).map(|_|()).ok_or(DeliveryState::Expired),
            result = input => result,
            () = tokio::time::sleep(timeout) => Err(DeliveryState::Expired),
        }
    }

    pub(super) async fn report_file(
        &self,
        id: &crate::runtime::identity::ArtifactId,
    ) -> Option<std::path::PathBuf> {
        let scope = self.execution_scope.as_ref()?;
        let file = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .report_files
            .entry(id.clone())
            .or_default()
            .clone();
        file.get_or_try_init(|| async {
            let reader = crate::tools::ArtifactStore::open_owned_reader(
                &self.agent_artifact_root(),
                &self.config.conversation_id,
                id,
            )
            .map_err(|error| error.to_string())?;
            crate::tools::managed_import::Writer::publish_report(
                scope,
                &self.config.conversation_id,
                reader,
            )
            .await
        })
        .await
        .ok()
        .cloned()
    }

    pub(crate) async fn report_for(
        &self,
        id: &SubagentId,
    ) -> Result<Option<crate::durable::wait::AgentAnswer>, AgentControlError> {
        let mut answer = self
            .config
            .mailbox
            .agent_answer(id)
            .map_err(|_| AgentControlError::Settlement)?;
        if let Some(answer) = &mut answer
            && let Some(report) = &mut answer.report
            && let Some(archive) = &mut report.archive
        {
            archive.client_path = self.report_file(&archive.artifact_id).await;
            if let Some(crate::message::types::UserContentBlock::RuntimeArchive(text)) =
                crate::durable::subagent_facts::archive_guidance(report)
            {
                answer.archive = Some(text.text);
            }
        }
        Ok(answer)
    }

    pub(crate) async fn interrupt_bound(
        &self,
        target: BoundAgentTarget,
    ) -> Result<AgentWaitResult, AgentControlError> {
        let captured = target.capture.ok_or(AgentControlError::Settlement)?;
        if let Some(id) = &captured.id {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let agent = state
                .agents
                .get(&target.agent)
                .ok_or(AgentControlError::Settlement)?;
            if agent.resuming.is_some() || &agent.latest_activation != id {
                return Err(stale());
            }
        }
        self.settle_captured_agent(&target.agent, true, Ok(captured))
            .await
    }

    fn select_activation(
        &self,
        id: &AgentId,
        selection: ActivationSelection,
    ) -> Result<CapturedAgentActivation, AgentControlError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let agent = state
            .agents
            .get(id)
            .ok_or_else(|| AgentControlError::Unknown(id.clone()))?;
        let activation = &state.records[state.index[&agent.latest_activation]];
        let awaiting_proof = state.has_recovery_obligation_for(id);
        let unavailable = match selection {
            ActivationSelection::Wait => agent.unavailable_for_wait(activation, awaiting_proof),
            ActivationSelection::InterruptIntent => agent.unavailable(activation, awaiting_proof),
        };
        if unavailable {
            return Err(AgentControlError::Settlement);
        }
        if let Some(reservation) = &agent.resuming {
            let activation_id = reservation.activation_id.clone();
            let admission = reservation.completion.subscribe();
            if matches!(selection, ActivationSelection::InterruptIntent) {
                reservation.cancellation.cancel();
                if let Some((_, reason)) = state.ownership_committing.get_mut(&activation_id) {
                    reason.get_or_insert(CancellationReason::UserRequested);
                }
            }
            return Ok(CapturedAgentActivation {
                id: Some(activation_id),
                admission: Some(admission),
            });
        }
        let waitable_result = matches!(selection, ActivationSelection::Wait)
            && activation.lifecycle != SubagentLifecycle::Interrupted;
        Ok(CapturedAgentActivation {
            id: (activation.lifecycle.is_active() || waitable_result)
                .then(|| agent.latest_activation.clone()),
            admission: None,
        })
    }

    fn settle_captured_agent(
        &self,
        id: &AgentId,
        interrupt: bool,
        captured: Result<CapturedAgentActivation, AgentControlError>,
    ) -> futures_util::future::BoxFuture<'static, Result<AgentWaitResult, AgentControlError>> {
        let wait = captured.as_ref().ok().and_then(|captured| {
            captured
                .id
                .as_ref()
                .map(|target| self.wait_until_settled(target))
        });
        let cancellation = interrupt.then(|| self.clone());
        let id = id.clone();
        Box::pin(async move {
            let CapturedAgentActivation {
                id: target,
                admission,
            } = captured?;
            if let Some(mut admission) = admission {
                loop {
                    let completion = *admission.borrow_and_update();
                    match completion {
                        AdmissionSettlement::Committed => break,
                        AdmissionSettlement::Failed => return Err(AgentControlError::Settlement),
                        AdmissionSettlement::RolledBack => {
                            return Ok(AgentWaitResult {
                                agent_id: id.clone(),
                                activation_id: target,
                                outcome: None,
                            });
                        }
                        AdmissionSettlement::Pending => {}
                    }
                    admission
                        .changed()
                        .await
                        .map_err(|_| AgentControlError::Settlement)?;
                }
            }
            let outcome = if let Some(wait) = wait {
                if let Some(registry) = cancellation {
                    let _ = registry.cancel(
                        target.as_ref().expect("captured activation"),
                        CancellationReason::UserRequested,
                    );
                }
                wait.await
            } else {
                None
            };
            if target.is_some()
                && !outcome.as_ref().is_some_and(|snapshot| {
                    snapshot.is_settled() && snapshot.state != super::SubagentState::Interrupted
                })
            {
                return Err(AgentControlError::Settlement);
            }
            Ok(AgentWaitResult {
                agent_id: id.clone(),
                activation_id: target,
                outcome,
            })
        })
    }

    /// Wait for the reserved/current activation or return the last settled result immediately.
    /// A captured reservation that rolls back returns its ID with no execution outcome.
    ///
    /// # Errors
    /// Unknown Agent or failed physical settlement/canonical publication.
    pub fn wait_agent(
        &self,
        id: &AgentId,
    ) -> futures_util::future::BoxFuture<'static, Result<AgentWaitResult, AgentControlError>> {
        self.settle_captured_agent(
            id,
            false,
            self.select_activation(id, ActivationSelection::Wait),
        )
    }

    /// Cancel the exact admission generation or committed activation, then settle it.
    ///
    /// # Errors
    /// Unknown Agent or failed physical settlement/canonical publication.
    pub async fn interrupt_agent(
        &self,
        id: &AgentId,
    ) -> Result<AgentWaitResult, AgentControlError> {
        self.settle_captured_agent(
            id,
            true,
            self.select_activation(id, ActivationSelection::InterruptIntent),
        )
        .await
    }

    /// Commit intent for the exact reserved or current activation; physical settlement remains separate.
    /// # Errors
    /// Unknown Agents and unavailable admission/settlement ownership are rejected.
    pub fn interrupt_agent_intent(
        &self,
        id: &AgentId,
    ) -> Result<Option<SubagentId>, AgentControlError> {
        let _settlement = self
            .config
            .mailbox
            .begin_settlement_admission()
            .map_err(|_| AgentControlError::Settlement)?;
        let captured = self.select_activation(id, ActivationSelection::InterruptIntent)?;
        if captured.admission.is_none()
            && let Some(activation) = &captured.id
        {
            self.cancel_intent(activation, CancellationReason::UserRequested)
                .map_err(|_| AgentControlError::Settlement)?
                .ok_or(AgentControlError::Settlement)?;
        }
        Ok(captured.id)
    }

    /// Selection and admission/reservation are one mutex transaction, never a
    /// status read followed by a separate steer/resume decision.
    ///
    /// # Errors
    /// Returns an error for invalid input, an unknown or stopping Agent, failed
    /// durable delivery, or failed activation admission.
    ///
    /// # Panics
    /// Panics if the internal invariant that durable Agents own an activation
    /// under the registry mutex is violated.
    #[allow(clippy::too_many_lines)]
    pub async fn send_message(
        &self,
        id: &AgentId,
        message: &str,
        origin: super::AgentActivationOrigin,
        permissions: super::super::ActivationPermissions,
        cancellation: CancellationSignal,
    ) -> Result<AgentMessageAccepted, AgentControlError> {
        self.send_message_with_attachments(id, message, &[], origin, permissions, cancellation)
            .await
    }
    pub(crate) fn check_message_target(&self, id: &AgentId) -> Result<(), AgentControlError> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let agent = state
            .agents
            .get(id)
            .ok_or_else(|| AgentControlError::Unknown(id.clone()))?;
        let activation = &state.records[state.index[&agent.latest_activation]];
        if activation.origin.once() {
            return Err(one_shot());
        }
        if agent.unavailable(activation, state.has_recovery_obligation_for(id)) {
            return Err(AgentControlError::Settlement);
        }
        Ok(())
    }

    /// Send Session-resolved files with guidance, or resume an inactive Agent.
    /// # Errors
    /// Rejects unknown Agents, transient settlement, invalid or empty input,
    /// and admission/publication failures without replaying the mutation.
    /// # Panics
    /// Panics if a durable Agent loses its activation under the registry mutex.
    #[allow(clippy::too_many_lines)]
    pub async fn send_message_with_attachments(
        &self,
        id: &AgentId,
        message: &str,
        attachments: &[crate::message::content::UploadedFileRef],
        origin: super::AgentActivationOrigin,
        permissions: super::super::ActivationPermissions,
        caller_cancellation: CancellationSignal,
    ) -> Result<AgentMessageAccepted, AgentControlError> {
        self.send_guarded(
            id,
            message,
            attachments,
            origin,
            permissions,
            caller_cancellation,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    pub(crate) async fn send_guarded(
        &self,
        id: &AgentId,
        message: &str,
        attachments: &[crate::message::content::UploadedFileRef],
        origin: super::AgentActivationOrigin,
        permissions: super::super::ActivationPermissions,
        caller_cancellation: CancellationSignal,
        bound: Option<&BoundAgentTarget>,
    ) -> Result<AgentMessageAccepted, AgentControlError> {
        enum Decision {
            Deliver(
                SubagentId,
                u64,
                tokio::sync::oneshot::Receiver<super::super::ipc::ChildGuidanceOutcome>,
                GuidanceTicket,
            ),
            Resume(
                Box<SubagentStartSpec>,
                Box<ResumeIdentity>,
                CancellationSignal,
                tokio::sync::watch::Sender<AdmissionSettlement>,
                Option<crate::runtime::types::LifecycleAdmission>,
                ResumeActivity,
            ),
        }
        if caller_cancellation.is_cancelled() {
            return Err(AgentControlError::Start(SubagentStartError::Cancelled));
        }
        if !Self::valid_guidance(message, attachments.len()) {
            return Err(AgentControlError::Message(
                SubagentSteerError::InvalidMessage {
                    bytes: message.len(),
                },
            ));
        }
        self.check_message_target(id)?;
        let ownership = self
            .config
            .spawn
            .product_root
            .runtime_ownership_admission()
            .await
            .map_err(|error| AgentControlError::Admission(error.to_string()))?;
        let mut changes = self.state_version.subscribe();
        let decision = loop {
            changes.borrow_and_update();
            let decision = {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                if state.goal_idle_committing {
                    None
                } else {
                    if caller_cancellation.is_cancelled() {
                        return Err(AgentControlError::Start(SubagentStartError::Cancelled));
                    }
                    let agent = state
                        .agents
                        .get(id)
                        .ok_or_else(|| AgentControlError::Unknown(id.clone()))?;
                    if let Some(bound) = bound
                        && (bound.agent != *id
                            || bound.activation() != Some(&agent.latest_activation)
                            || Some(bound.selected_state) != Self::agent_state_locked(&state, id))
                    {
                        return Err(stale());
                    }
                    let activation_id = agent.latest_activation.clone();
                    let activation = &state.records[state.index[&activation_id]];
                    if activation.origin.once() {
                        return Err(one_shot());
                    }
                    if activation.lifecycle == SubagentLifecycle::Running
                        && !permissions.permits(&agent.authority.resolved)
                    {
                        return Err(AgentControlError::Admission("The original role is unavailable or its capabilities were revoked. Start a new task with an available profile.".into()));
                    }
                    if agent.unavailable(activation, state.has_recovery_obligation_for(id)) {
                        return Err(AgentControlError::Settlement);
                    }
                    if agent.resuming.is_some() {
                        return Err(AgentControlError::Stopping);
                    }
                    let decision = match activation.lifecycle {
                        SubagentLifecycle::Running => {
                            let (sequence, answer, ticket) = self
                                .admit_guidance_locked(
                                    &mut state,
                                    &activation_id,
                                    message,
                                    attachments,
                                )
                                .map_err(|error| match error {
                                    SubagentSteerError::ControlLost => {
                                        AgentControlError::NotDelivered
                                    }
                                    error => AgentControlError::Message(error),
                                })?;
                            Decision::Deliver(activation_id, sequence, answer, ticket)
                        }
                        lifecycle
                            if lifecycle.is_terminal() && activation.physical_settlement_proven =>
                        {
                            let admission =
                                self.config.mailbox.begin_running_admission().map_err(|_| {
                                    AgentControlError::Start(
                                        SubagentStartError::ConversationInactive,
                                    )
                                })?;
                            let activation_id = SubagentId::for_conversation(
                                &self.config.conversation_id,
                                state.next_ordinal,
                            );
                            state.next_ordinal += 1;
                            let cancellation = caller_cancellation.child();
                            let agent =
                                state.agents.get_mut(id).expect("looked up under same lock");
                            let spec = SubagentStartSpec {
                                authority: (*agent.authority).clone(),
                                admission: super::ActivationAdmission {
                                    attachments: attachments.to_vec(),
                                    task: message.into(),
                                    context: None,
                                    origin: origin.clone(),
                                    terminal: SubagentTerminalMode::Normal,
                                    approval_mode: permissions.approval_mode,
                                },
                                task_name: None,
                            };
                            let (completion, _) =
                                tokio::sync::watch::channel(AdmissionSettlement::Pending);
                            agent.resuming = Some(ResumeReservation {
                                activation_id: activation_id.clone(),
                                identity_persisted: false,
                                origin: spec.admission.origin.clone(),
                                cancellation: cancellation.clone(),
                                completion: completion.clone(),
                            });
                            Decision::Resume(
                                Box::new(spec),
                                Box::new(ResumeIdentity {
                                    activation_id,
                                    workspace: agent.workspace.clone(),
                                    agent_id: id.clone(),
                                    conversation_id: agent.conversation_id.clone(),
                                    physical_owner: None,
                                }),
                                cancellation,
                                completion,
                                admission,
                                ResumeActivity::new_under_lock(self),
                            )
                        }
                        _ => return Err(AgentControlError::Stopping),
                    };
                    let index = state.index[&state.agents[id].latest_activation];
                    if matches!(&decision, Decision::Resume(..)) {
                        super::observation::publish_snapshot(
                            &mut state,
                            &self.state_version,
                            index,
                        );
                    }
                    Some(decision)
                }
            };
            if let Some(decision) = decision {
                break decision;
            }
            tokio::select! {
                biased;
                () = caller_cancellation.cancelled() => {
                    return Err(AgentControlError::Start(SubagentStartError::Cancelled));
                }
                notification = changes.changed() => {
                    notification.map_err(|_| AgentControlError::Settlement)?;
                }
            }
        };
        match decision {
            Decision::Deliver(activation_id, sequence, answer, ticket) => {
                drop(ownership);
                let outcome = answer.await;
                self.record_child_decision(&activation_id, sequence, &outcome);
                #[cfg(test)]
                let acknowledgement_hook = {
                    let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                    state.steer_acknowledgement_hook.clone()
                };
                #[cfg(test)]
                if let Some(hook) = acknowledgement_hook {
                    hook.park().await;
                }

                let message_id = match outcome {
                    Ok(super::super::ipc::ChildGuidanceOutcome::Accepted(message_id)) => message_id,
                    Ok(super::super::ipc::ChildGuidanceOutcome::Refused(refusal)) => {
                        return Err(AgentControlError::Message(
                            SubagentSteerError::ChildRefused {
                                detail: refusal.to_string(),
                            },
                        ));
                    }
                    Err(_) => {
                        return Err(
                            if ticket
                                .write_started
                                .load(std::sync::atomic::Ordering::Acquire)
                            {
                                AgentControlError::DeliveryUnknown
                            } else {
                                AgentControlError::NotDelivered
                            },
                        );
                    }
                };
                Ok(AgentMessageAccepted {
                    agent_id: id.clone(),
                    message_id,
                    activation_id,
                    resumed: false,
                })
            }
            Decision::Resume(spec, mut identity, cancellation, completion, admission, activity) => {
                let registry = self.clone();
                let owner_task = tokio::spawn(async move {
                    let _activity = activity;
                    let _admission = admission;
                    #[cfg(test)]
                    let mut test_gates = registry.state.lock().unwrap().resume_test_gates.take();
                    let mut reserved = false;
                    let mut allocation_started = false;
                    let mut result = async {
                        #[cfg(test)]
                        let preflight_hook =
                            registry.state.lock().unwrap().resume_preflight_hook.take();
                        #[cfg(test)]
                        if let Some(hook) = preflight_hook {
                            hook.wait();
                        }
                        if cancellation.is_cancelled() {
                            return Err(SubagentStartError::Cancelled);
                        }
                        // The mutex reservation still owns this exact Agent/activation
                        // and frozen authority. Filesystem I/O stays off that mutex.
                        super::preparation::validate_execution_workspace(
                            &identity.workspace,
                            registry.execution_scope.as_ref(),
                        )?;
                        if cancellation.is_cancelled() {
                            return Err(SubagentStartError::Cancelled);
                        }
                        allocation_started = true;
                        #[cfg(test)]
                        let authority_hook =
                            registry.state.lock().unwrap().authority_install_hook.take();
                        #[cfg(test)]
                        if let Some(hook) = authority_hook {
                            hook.wait();
                        }
                        identity.physical_owner =
                            Some(std::sync::Arc::new(registry.finish_physical_reservation(
                                &identity.conversation_id,
                                &identity.activation_id,
                                super::super::physical_recovery::ParentPhysicalLease::reserve(
                                    &registry.config.spawn.product_root,
                                    &registry.config.spawn.session_id,
                                    &identity.conversation_id,
                                    &identity.activation_id,
                                ),
                            )?));
                        {
                            let mut state = registry
                                .state
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner);
                            let agent = state
                                .agents
                                .get_mut(&identity.agent_id)
                                .expect("reserved Agent remains owned");
                            let reservation = agent
                                .resuming
                                .as_mut()
                                .expect("admission owner retains its reservation");
                            assert_eq!(reservation.activation_id, identity.activation_id);
                            reservation.identity_persisted = true;
                            let latest = agent.latest_activation.clone();
                            let index = state.index[&latest];
                            super::observation::publish_snapshot(
                                &mut state,
                                &registry.state_version,
                                index,
                            );
                        }
                        if cancellation.is_cancelled() {
                            return Err(SubagentStartError::Cancelled);
                        }
                        #[cfg(test)]
                        let reserved_hook =
                            registry.state.lock().unwrap().reserved_commit_hook.take();
                        #[cfg(test)]
                        if let Some(hook) = reserved_hook {
                            hook.wait();
                        }
                        let receipt = registry
                            .config
                            .mailbox
                            .commit_agent_activation_admission(
                                &ownership,
                                super::super::admission_event(
                                    &registry.config.conversation_id,
                                    &identity.agent_id,
                                    &identity.activation_id,
                                    &spec.admission.origin,
                                    crate::events::types::AgentActivationAdmissionPhase::Reserved,
                                    registry.config.clock.now(),
                                ),
                            )
                            .map_err(|error| SubagentStartError::Durability {
                                detail: error.to_string(),
                            })?;
                        reserved = true;
                        {
                            let mut state = registry
                                .state
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner);
                            let agent = &state.agents[&identity.agent_id];
                            assert!(
                                agent
                                    .resuming
                                    .as_ref()
                                    .is_some_and(|reservation| reservation.activation_id
                                        == identity.activation_id)
                            );
                            let index = state.index[&agent.latest_activation];
                            super::observation::publish_committed_snapshot(
                                &mut state,
                                &registry.state_version,
                                index,
                                &receipt,
                            );
                        }
                        drop(ownership);
                        let prepared = registry
                            .prepare_inner(&spec, &cancellation, Some((&identity, &permissions)))
                            .await?;
                        #[cfg(test)]
                        if let Some(gates) = test_gates.as_mut() {
                            let (unused, _) = tokio::sync::oneshot::channel();
                            let _ = std::mem::replace(&mut gates.staged, unused).send(());
                            let _ = (&mut gates.release_staged).await;
                        }
                        registry.commit(prepared, &cancellation).await
                    }
                    .await;
                    #[cfg(test)]
                    if let Some(owner) = &identity.physical_owner {
                        let hook = registry.state.lock().unwrap().resume_cleanup_hook.take();
                        if let Some(hook) = hook {
                            hook(owner);
                        }
                    }
                    if !reserved && result.is_err() && identity.physical_owner.is_some() {
                        registry.retain_unreserved_allocation(
                            &identity.conversation_id,
                            &identity.activation_id,
                        );
                    }
                    let mut rollback_sequence = None;
                    if reserved && !matches!(&result, Ok(SubagentStartOutcome::Accepted(_))) {
                        let mut physical_settlement_proven = match &result {
                            Ok(SubagentStartOutcome::RolledBack) => true,
                            Err(error) => error.rollback_is_proven(),
                            Ok(SubagentStartOutcome::Accepted(_)) => {
                                unreachable!("accepted activation never rolls back admission")
                            }
                        };
                        if physical_settlement_proven
                            && let Some(owner) = &identity.physical_owner
                            && let Err(error) = owner.publish_quiescent()
                        {
                            physical_settlement_proven = false;
                            result = Err(SubagentStartError::Rollback {
                                detail: format!(
                                    "rollback recovery proof publication failed: {error}"
                                ),
                            });
                        }
                        let publication = async {
                            let ownership = registry.config.spawn.product_root.runtime_ownership_admission().await
                                .map_err(|error| error.to_string())?;
                            registry.config.mailbox.commit_agent_activation_admission(&ownership, super::super::admission_event(
                                &registry.config.conversation_id, &identity.agent_id, &identity.activation_id,
                                &spec.admission.origin,
                                crate::events::types::AgentActivationAdmissionPhase::RolledBack { physical_settlement_proven },
                                registry.config.clock.now(),
                            )).map_err(|error| error.to_string())
                        }.await;
                        match publication {
                            Ok(receipt) => rollback_sequence = Some(receipt),
                            Err(detail) => {
                                result = Err(SubagentStartError::Rollback {
                                    detail: format!(
                                        "admission rollback proof could not be committed: {detail}"
                                    ),
                                });
                            }
                        }
                    }
                    {
                        let mut state = registry
                            .state
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        let unreserved = state
                            .recovery_unreserved
                            .contains_key(&identity.activation_id);
                        let agent = state
                            .agents
                            .get_mut(&identity.agent_id)
                            .expect("durable Agent survives activation");
                        if unreserved {
                            agent.finish_resume(&identity.activation_id);
                        } else if matches!(&result, Err(SubagentStartError::Rollback { .. })) {
                            if let Some(reservation) = &mut agent.resuming {
                                reservation
                                    .completion
                                    .send_replace(AdmissionSettlement::Failed);
                            }
                        } else {
                            agent.finish_resume(&identity.activation_id);
                        }
                        if state.agents[&identity.agent_id]
                            .resuming
                            .as_ref()
                            .is_some_and(|reservation| {
                                matches!(
                                    *reservation.completion.borrow(),
                                    AdmissionSettlement::Failed
                                )
                            })
                        {
                            state.failed_admissions.insert(identity.agent_id.clone());
                        } else {
                            state.failed_admissions.remove(&identity.agent_id);
                        }
                        let index =
                            state.index[&state.agents[&identity.agent_id].latest_activation];
                        if let Some(sequence) = rollback_sequence {
                            super::observation::publish_committed_snapshot(
                                &mut state,
                                &registry.state_version,
                                index,
                                &sequence,
                            );
                        } else {
                            super::observation::publish_snapshot(
                                &mut state,
                                &registry.state_version,
                                index,
                            );
                        }
                    }
                    let had_physical_owner = identity.physical_owner.is_some();
                    if allocation_started
                        && !reserved
                        && !matches!(&result, Ok(SubagentStartOutcome::Accepted(_)))
                    {
                        drop(identity.physical_owner.take());
                        registry.reconcile_recovered_settlements();
                        registry.start_recovery_reconciliation();
                        registry
                            .wait_recovery_settlement_for(&identity.activation_id)
                            .await;
                    }
                    let recovery_pending = registry
                        .state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .recovery_pending
                        .contains(&identity.activation_id);
                    let completion_outcome = match &result {
                        _ if !allocation_started => AdmissionSettlement::RolledBack,
                        _ if recovery_pending || !had_physical_owner => AdmissionSettlement::Failed,
                        Err(SubagentStartError::Rollback { .. }) => AdmissionSettlement::Failed,
                        Ok(SubagentStartOutcome::Accepted(_)) => AdmissionSettlement::Committed,
                        _ => AdmissionSettlement::RolledBack,
                    };
                    completion.send_replace(completion_outcome);
                    #[cfg(test)]
                    if let Some(gates) = test_gates {
                        let _ = gates.published.send(());
                        let _ = gates.release_published.await;
                    }
                    match result.map_err(|error| match error {
                        SubagentStartError::Rollback { .. } => AgentControlError::Settlement,
                        error => AgentControlError::Start(error),
                    })? {
                        SubagentStartOutcome::Accepted(accepted) => {
                            let message_id = registry
                                .wait_for_input_acceptance(&accepted.subagent_id)
                                .await?;
                            Ok(AgentMessageAccepted {
                                agent_id: identity.agent_id,
                                message_id,
                                activation_id: accepted.subagent_id,
                                resumed: true,
                            })
                        }
                        SubagentStartOutcome::RolledBack => {
                            Err(AgentControlError::Start(SubagentStartError::Cancelled))
                        }
                    }
                });
                #[cfg(test)]
                {
                    self.state.lock().unwrap().resume_owner_abort = Some(owner_task.abort_handle());
                }
                owner_task
                    .await
                    .map_err(|error| AgentControlError::Admission(error.to_string()))?
            }
        }
    }
}

pub(super) const SUBAGENT_LIFECYCLE_KINDS: &[&str] = &[
    "agent_activation_admission",
    "subagent_ownership_committed",
    "subagent_terminal_published",
    "subagent_terminal_settled",
    "subagent_physical_settlement_proven",
];

fn load_durable_agent_authority(
    store: &dyn crate::durable::JournalStore,
    agent_id: &rustx_identity::AgentId,
) -> Result<DurableAgentAuthority, crate::durable::ConversationStoreError> {
    let private = store.load_agent_authority(agent_id)?;
    let mut authority: DurableAgentAuthority =
        serde_json::from_value(private.authority).map_err(|_| {
            crate::durable::ConversationStoreError::InvalidReference(
                "decode private Agent authority".to_owned(),
            )
        })?;
    let credentials = crate::credentials::CredentialSnapshot::new(private.credentials);
    authority
        .resolved
        .model
        .restore_admitted_credentials(&credentials)
        .map_err(|_| {
            crate::durable::ConversationStoreError::InvalidReference(
                "restore private Agent provider credentials".to_owned(),
            )
        })?;
    for binding in authority.resolved.materialization.sources.values_mut() {
        if !binding.credentials.client_owned {
            binding.credentials.capture(credentials.clone());
        }
    }
    Ok(authority)
}

impl SubagentRegistry {
    #[allow(clippy::too_many_lines)]
    pub(crate) fn restore_agents(
        &self,
        store: &dyn crate::durable::JournalStore,
    ) -> Result<(), crate::durable::ConversationStoreError> {
        use crate::durable::ConversationStoreError;
        use crate::events::types::RuntimeEvent;
        let mut pending_admissions = std::collections::BTreeMap::new();
        let mut unsettled = std::collections::BTreeSet::new();
        let mut events = Vec::new();
        let mut authorities = std::collections::BTreeMap::new();
        for envelope in crate::durable::presentation::all_facts(store, SUBAGENT_LIFECYCLE_KINDS)? {
            if let RuntimeEvent::SubagentOwnershipCommitted {
                admitted_authority: Some(agent_id),
                ..
            } = &envelope.event
            {
                authorities.insert(
                    agent_id.clone(),
                    load_durable_agent_authority(store, agent_id)?,
                );
            }
            events.push(envelope);
        }
        let consumed = super::super::physical_recovery::consumed_session_allocations(
            &self.config.spawn.product_root,
            &self.config.spawn.session_id,
        )
        .map_err(|error| ConversationStoreError::InvalidReference(error.to_string()))?;
        let next_ordinal = consumed
            .iter()
            .map(|(activation, _)| activation)
            .chain(events.iter().filter_map(|envelope| match &envelope.event {
                RuntimeEvent::SubagentOwnershipCommitted { subagent_id, .. } => Some(subagent_id),
                RuntimeEvent::AgentActivationAdmission { activation_id, .. } => Some(activation_id),
                _ => None,
            }))
            .filter_map(|id| id.conversation_ordinal(&self.config.conversation_id))
            .map(|ordinal| ordinal.saturating_add(1))
            .max()
            .unwrap_or(1);
        let recorded: std::collections::BTreeSet<_> = events
            .iter()
            .filter_map(|envelope| match &envelope.event {
                RuntimeEvent::SubagentOwnershipCommitted { subagent_id, .. } => {
                    Some(subagent_id.clone())
                }
                RuntimeEvent::AgentActivationAdmission { activation_id, .. } => {
                    Some(activation_id.clone())
                }
                _ => None,
            })
            .collect();
        let inherited = store.inherited_addresses()?;
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        for name in &inherited.agent_names {
            state.occupy_name(name);
        }
        state.inherited_names = inherited.agent_names;
        state.next_ordinal = state.next_ordinal.max(next_ordinal);
        for envelope in events {
            match envelope.event {
                RuntimeEvent::AgentActivationAdmission {
                    agent_id,
                    activation_id,
                    origin,
                    phase,
                } => match phase {
                    crate::events::types::AgentActivationAdmissionPhase::Reserved => {
                        pending_admissions.insert(activation_id, (agent_id, origin));
                    }
                    crate::events::types::AgentActivationAdmissionPhase::RolledBack {
                        physical_settlement_proven: true,
                    } => {
                        pending_admissions.remove(&activation_id);
                    }
                    crate::events::types::AgentActivationAdmissionPhase::RolledBack {
                        physical_settlement_proven: false,
                    } => {}
                },
                RuntimeEvent::SubagentOwnershipCommitted {
                    parent_agent_id,
                    expires_at,
                    subagent_id,
                    child_agent_id,
                    child_conversation_id,
                    origin,
                    admitted_authority,
                    workspace,
                    task_name,
                    ownership: crate::events::types::SubagentOwnershipKind::Normal,
                    ..
                } => {
                    let Some(task_name) = task_name else {
                        return Err(ConversationStoreError::InvalidReference(format!(
                            "Agent {child_agent_id} activation has no task name"
                        )));
                    };
                    if let Some(existing) = state.agents.get(&child_agent_id) {
                        let prior = &state.records[state.index[&existing.latest_activation]];
                        if admitted_authority.is_some()
                            || existing.task_name != task_name
                            || existing.conversation_id != child_conversation_id
                            || prior.parent_agent_id != parent_agent_id
                            || prior.workspace != workspace
                        {
                            return Err(ConversationStoreError::InvalidReference(format!(
                                "Agent {child_agent_id} changed admitted authority or identity"
                            )));
                        }
                    } else if admitted_authority.is_none() {
                        return Err(ConversationStoreError::InvalidReference(format!(
                            "Agent {child_agent_id} has no initial frozen authority"
                        )));
                    }
                    pending_admissions.remove(&subagent_id);
                    unsettled.insert(subagent_id.clone());
                    if let Some(reference) = admitted_authority {
                        if reference != child_agent_id {
                            return Err(ConversationStoreError::InvalidReference(
                                "Agent authority reference names a different identity".to_owned(),
                            ));
                        }
                        if state.task_name_taken(&task_name) {
                            return Err(ConversationStoreError::InvalidReference(format!(
                                "Agent {child_agent_id} reuses the task name {task_name}"
                            )));
                        }
                        let authority = authorities
                            .remove(&child_agent_id)
                            .expect("referenced Agent authority loaded before registry replay");
                        state.occupy_name(&task_name);
                        state.index_agent_creation(&child_agent_id, envelope.sequence);
                        state
                            .agent_names
                            .insert(task_name.clone(), child_agent_id.clone());
                        state.agents.insert(
                            child_agent_id.clone(),
                            AgentRecord {
                                authority: Arc::new(authority),
                                workspace: workspace.clone(),
                                conversation_id: child_conversation_id.clone(),
                                task_name: task_name.clone(),
                                latest_activation: subagent_id.clone(),
                                resuming: None,
                            },
                        );
                    }
                    let agent = state
                        .agents
                        .get_mut(&child_agent_id)
                        .expect("initial authority validated above");
                    agent.latest_activation = subagent_id.clone();
                    let spec = agent.authority.clone();
                    if !state.index.contains_key(&subagent_id) {
                        let index = state.records.len();
                        state.index.insert(subagent_id.clone(), index);
                        let evidence = crate::runtime::recovery::SubagentEvidence {
                            subagent_id,
                            child_agent_id,
                            child_conversation_id,
                            origin,
                            agent: spec.resolved.agent.as_str().to_owned(),
                            definition_digest: spec.resolved.definition_digest.as_str().to_owned(),
                            profile_digest: spec.resolved.profile_digest().as_str().to_owned(),
                            ownership: crate::events::types::SubagentOwnershipKind::Normal,
                            workspace,
                            started_at: envelope.timestamp,
                            expires_at,
                        };
                        let mut record =
                            SubagentRecord::recovered(parent_agent_id, &evidence, Some(task_name))?;
                        record.profile = Some(Arc::new(SubagentExecutionProfile::from_frozen(
                            &spec.resolved.model,
                        )));
                        state.records.push(record);
                    }
                }
                RuntimeEvent::SubagentOwnershipCommitted {
                    parent_agent_id,
                    expires_at,
                    subagent_id,
                    child_agent_id,
                    child_conversation_id,
                    origin,
                    agent,
                    definition_digest,
                    profile_digest,
                    admitted_authority,
                    workspace,
                    task_name,
                    ownership: crate::events::types::SubagentOwnershipKind::Workflow,
                } => {
                    if admitted_authority.is_some() || task_name.is_some() {
                        return Err(ConversationStoreError::InvalidReference(
                            "a finite Workflow child cannot own durable Agent authority".into(),
                        ));
                    }
                    unsettled.insert(subagent_id.clone());
                    if !state.index.contains_key(&subagent_id) {
                        let index = state.records.len();
                        state.index.insert(subagent_id.clone(), index);
                        let evidence = crate::runtime::recovery::SubagentEvidence {
                            subagent_id,
                            child_agent_id,
                            child_conversation_id,
                            origin,
                            agent,
                            definition_digest,
                            profile_digest,
                            ownership: crate::events::types::SubagentOwnershipKind::Workflow,
                            workspace,
                            started_at: envelope.timestamp,
                            expires_at,
                        };
                        state.records.push(SubagentRecord::recovered(
                            parent_agent_id,
                            &evidence,
                            None,
                        )?);
                    }
                }
                RuntimeEvent::SubagentTerminalPublished {
                    subagent_id,
                    state: terminal,
                    physical_settlement_proven,
                    ..
                }
                | RuntimeEvent::SubagentTerminalSettled {
                    subagent_id,
                    state: terminal,
                    physical_settlement_proven,
                    ..
                } => {
                    unsettled.remove(&subagent_id);
                    if let Some(&index) = state.index.get(&subagent_id) {
                        state.records[index].physical_settlement_proven =
                            physical_settlement_proven;
                        state.records[index].lifecycle =
                            SubagentLifecycle::from_terminal(terminal, physical_settlement_proven);
                        if !physical_settlement_proven {
                            state.recovery_pending.insert(subagent_id);
                        }
                    }
                }
                RuntimeEvent::SubagentPhysicalSettlementProven { subagent_id, .. } => {
                    state.recovery_pending.remove(&subagent_id);
                    if let Some(&index) = state.index.get(&subagent_id) {
                        state.records[index].physical_settlement_proven = true;
                    }
                }
                _ => {}
            }
        }
        for (activation, conversation) in consumed {
            if activation
                .conversation_ordinal(&self.config.conversation_id)
                .is_none()
                || recorded.contains(&activation)
            {
                continue;
            }
            if let Some(previous) = state
                .recovery_unreserved
                .insert(activation.clone(), conversation.clone())
                && previous != conversation
            {
                return Err(ConversationStoreError::InvalidReference(format!(
                    "physical allocation {activation} names multiple child Conversations"
                )));
            }
            state.recovery_pending.insert(activation);
        }
        for (activation_id, (agent_id, origin)) in pending_admissions {
            if let Some(agent) = state.agents.get_mut(&agent_id) {
                let (completion, _) = tokio::sync::watch::channel(AdmissionSettlement::Failed);
                agent.resuming = Some(ResumeReservation {
                    activation_id: activation_id.clone(),
                    identity_persisted: true,
                    origin,
                    cancellation: CancellationSignal::new(),
                    completion,
                });
                state.failed_admissions.insert(agent_id);
                state.recovery_pending.insert(activation_id);
            }
        }
        for activation in unsettled {
            if let Some(&index) = state.index.get(&activation)
                && state
                    .agents
                    .contains_key(&state.records[index].child_agent_id)
            {
                // Recovery terminalizes every orphan before this replay, so an
                // ownership without any terminal fact has an unresolvable
                // canonical publication obligation. Fail closed on its own
                // record; no later proof can make it a completed activation.
                state.records[index].publication_abandoned = true;
            }
        }
        for index in 0..state.records.len() {
            state.refresh_activity(index);
        }
        drop(state);
        self.reconcile_recovered_settlements();
        self.start_recovery_reconciliation();
        Ok(())
    }
}

struct ResumeActivity {
    count: Arc<super::AtomicUsize>,
    changes: tokio::sync::watch::Sender<u64>,
}
impl ResumeActivity {
    fn new_under_lock(registry: &SubagentRegistry) -> Self {
        registry
            .resume_activity
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        registry
            .state_version
            .send_modify(|revision| *revision += 1);
        Self {
            count: registry.resume_activity.clone(),
            changes: registry.state_version.clone(),
        }
    }
}
impl Drop for ResumeActivity {
    fn drop(&mut self) {
        self.count.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        self.changes.send_modify(|revision| *revision += 1);
    }
}

#[cfg(all(test, rustx_loom))]
#[test]
fn loom_resume_activity_stays_visible_until_the_last_guard_drops() {
    use loom::sync::atomic::{AtomicBool, Ordering};
    use loom::{cell::Cell, thread};

    let (_dir, config) = super::tests::loom_config();
    loom::model(move || {
        let registry = SubagentRegistry::new(config.clone());
        let active = || registry.with_activity(|active, _, _, _| active);
        assert_eq!(active(), Some(false));
        let first = {
            let _state = registry.state.lock().unwrap();
            ResumeActivity::new_under_lock(&registry)
        };
        assert_eq!(active(), Some(true));

        let second_acquired = loom::sync::Arc::new(Cell::new(false));
        let witness = second_acquired.clone();
        let owner = registry.clone();
        let reserve = thread::spawn(move || {
            let _state = owner.state.lock().unwrap();
            let guard = ResumeActivity::new_under_lock(&owner);
            witness.set(true);
            guard
        });
        let releasing = loom::sync::Arc::new(AtomicBool::new(false));
        let started = releasing.clone();
        let release = thread::spawn(move || {
            started.store(true, Ordering::Relaxed);
            drop(first);
        });
        registry.with_activity(|active, _, _, _| {
            if !active {
                assert!(releasing.load(Ordering::Relaxed));
                assert!(!second_acquired.get());
            }
        });
        let second = reserve.join().unwrap();
        release.join().unwrap();
        assert_eq!(active(), Some(true));
        drop(second);
        assert_eq!(active(), Some(false));
    });
}

//! Native, provider-independent human interaction coordination (Issue #100,
//! extending the Issue #64 approval seam).
//!
//! An interaction is a small runtime-owned rendezvous.  The coordinator owns
//! identity allocation, pending publication, the one terminal transition,
//! and the waiter handoff; it never owns Agent Loop execution, canonical
//! history, or a tool executor.
//!
//! ```text
//! pre-tool policy/tool -> typed interaction facts -> InteractionCoordinator
//!                                      |
//!                               session view projection
//!                                      |
//!                                typed response
//!                                      |
//!                               original owner resumes
//! ```
//!
//! Native tool questionnaires have an executable wait record attached to
//! the original occurrence. Only reentry through that same owner can restore
//! a pending prompt or consume its settlement. Approvals and audit-only
//! interactions remain process-owned.
//! The coordinator commits
//! the requested fact **before** the prompt is released to a client, and the
//! settled fact **before** the semantic waiter is released, which is what
//! makes the durable order
//!
//! ```text
//! InteractionRequested -> prompt reaches the client
//! InteractionSettled(Approved) -> ToolExecutionStarted -> external side effect
//! ```
//!
//! observable. Historical approvals grant no authority to a later process.

use crate::runtime::wait::NativeWait;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

pub(crate) mod source;
use rustx_events::runtime::interaction::{
    InteractionAdmissionError, InteractionExecution, InteractionFailure, InteractionOutcome,
    InteractionRef, InteractionRequest, InteractionResponse, InteractionRouteError,
    interaction_requested_event_id, interaction_settled_event_id,
};
pub(crate) use source::PendingInteractionSource;

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

#[cfg(test)]
use crate::runtime::identity::ToolCallId;
use crate::runtime::identity::{AttemptId, ConversationId, InteractionId, ToolId, TurnId};
use rustx_events::interaction::{
    InteractionSettlement, InteractionSubject, interaction_arguments_digest,
    normalize_questionnaire_response, validate_interaction_settlement,
    validate_interaction_subject,
};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_transcript::runtime::cancellation::ExecutionCancellation;
use rustx_transcript::runtime::types::{
    CancellationReason, ConversationLifecycle, LifecycleAdmission,
};
use rustx_transcript::tools::types::{ToolInvocationMode, ToolOrigin};
use {
    rustx_session::ConversationInteractionAudit,
    rustx_transcript::durable::canonical::TranscriptCursor,
};

use rustx_events::interaction::{
    AnswerSpecification, InteractionRequester, QuestionnaireResponse, QuestionnaireSpecification,
};
#[cfg(test)]
use rustx_events::interaction::{
    MultiChoiceSpecification, OptionAnswer, OptionSpecification, OptionsAnswer,
    QuestionSpecification, QuestionnaireAnswer, QuestionnaireAnswerEntry, QuestionnaireSubmission,
    SingleChoiceSpecification,
};

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ApprovalFacts {
    pub(crate) invocation_id: rustx_transcript::tools::types::ToolInvocationId,
    pub(crate) tool_id: ToolId,
    pub(crate) tool_name: String,
    pub(crate) origin: ToolOrigin,
    pub(crate) mode: ToolInvocationMode,
    pub(crate) approval_mode:
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode,
    pub(crate) cwd: Option<String>,
    pub(crate) arguments: serde_json::Value,
    pub(crate) audit_arguments: serde_json::Value,
    pub(crate) reason: String,
}

impl ApprovalFacts {
    fn into_published(
        self,
        conversation_id: ConversationId,
        execution: InteractionExecution,
        id: InteractionId,
    ) -> (InteractionRequest, InteractionSubject) {
        let subject = InteractionSubject::Approval {
            invocation_id: self.invocation_id.clone(),
            tool_id: self.tool_id.clone(),
            tool_name: self.tool_name.clone(),
            arguments_digest: interaction_arguments_digest(&self.audit_arguments),
            reason: self.reason.clone(),
        };
        let request = InteractionRequest {
            id,
            conversation_id,
            execution,
            kind: rustx_events::runtime::interaction::InteractionKind::Approval {
                invocation_id: self.invocation_id,
                tool_id: self.tool_id,
                tool_name: self.tool_name,
                origin: self.origin,
                mode: self.mode,
                approval_mode: self.approval_mode,
                cwd: self.cwd,
                arguments: self.arguments,
                reason: self.reason,
            },
        };
        (request, subject)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QuestionnaireFacts {
    pub(crate) invocation_id: rustx_transcript::tools::types::ToolInvocationId,
    pub(crate) requester: InteractionRequester,
    pub(crate) questionnaire: QuestionnaireSpecification,
}

impl QuestionnaireFacts {
    pub(crate) fn validate(&self) -> Result<(), String> {
        validate_interaction_subject(&InteractionSubject::Questionnaire {
            invocation_id: self.invocation_id.clone(),
            requester: self.requester.clone(),
            questionnaire: self.questionnaire.clone(),
        })
    }

    fn into_published(
        self,
        conversation_id: ConversationId,
        execution: InteractionExecution,
        id: InteractionId,
    ) -> (InteractionRequest, InteractionSubject) {
        // A one-time browser URL belongs only to the pending request. The
        // audit needs the decision vocabulary, never the navigation token.
        let mut questionnaire = self.questionnaire.clone();
        for question in &mut questionnaire.questions {
            if let AnswerSpecification::SingleChoice(choice) = &mut question.answer
                && let Some(url) = choice.external_url.take()
            {
                question.question = question.question.replace(&url, "[link]");
            }
        }
        let subject = InteractionSubject::Questionnaire {
            invocation_id: self.invocation_id.clone(),
            requester: self.requester.clone(),
            questionnaire,
        };
        let request = InteractionRequest {
            id,
            conversation_id,
            execution,
            kind: rustx_events::runtime::interaction::InteractionKind::Questionnaire {
                invocation_id: self.invocation_id.clone(),
                requester: self.requester,
                questionnaire: self.questionnaire,
            },
        };
        (request, subject)
    }
}

fn audit_settlement(outcome: &InteractionOutcome) -> InteractionSettlement {
    match outcome {
        rustx_events::runtime::interaction::InteractionOutcome::Responded { response } => {
            match response {
                rustx_events::runtime::interaction::InteractionResponse::Review { response } => {
                    InteractionSettlement::Reviewed {
                        response: response.clone(),
                    }
                }
                rustx_events::runtime::interaction::InteractionResponse::Approval { decision } => {
                    match decision {
                        rustx_events::runtime::interaction::ApprovalDecision::Allow => {
                            InteractionSettlement::Approved
                        }
                        rustx_events::runtime::interaction::ApprovalDecision::Deny { reason } => {
                            InteractionSettlement::Denied {
                                reason: reason.clone(),
                            }
                        }
                    }
                }
                rustx_events::runtime::interaction::InteractionResponse::Questionnaire {
                    response,
                } => match response {
                    QuestionnaireResponse::Submitted(submission) => {
                        InteractionSettlement::QuestionnaireSubmitted {
                            submission: submission.clone(),
                        }
                    }
                    QuestionnaireResponse::Declined => InteractionSettlement::QuestionnaireDeclined,
                },
            }
        }
        rustx_events::runtime::interaction::InteractionOutcome::Cancelled { reason } => {
            InteractionSettlement::Cancelled { reason: *reason }
        }
        rustx_events::runtime::interaction::InteractionOutcome::DeadlineExpired { kind } => {
            InteractionSettlement::DeadlineExpired { kind: *kind }
        }
    }
}

fn questionnaire_outcome(
    settlement: InteractionSettlement,
) -> Result<InteractionOutcome, InteractionFailure> {
    let response = match settlement {
        InteractionSettlement::Cancelled { reason } => {
            return Ok(
                rustx_events::runtime::interaction::InteractionOutcome::Cancelled { reason },
            );
        }
        InteractionSettlement::DeadlineExpired { kind } => {
            return Ok(
                rustx_events::runtime::interaction::InteractionOutcome::DeadlineExpired { kind },
            );
        }
        InteractionSettlement::QuestionnaireSubmitted { submission } => {
            QuestionnaireResponse::Submitted(submission)
        }
        InteractionSettlement::QuestionnaireDeclined => QuestionnaireResponse::Declined,
        _ => return Err(rustx_events::runtime::interaction::InteractionFailure::Invalid),
    };
    Ok(
        rustx_events::runtime::interaction::InteractionOutcome::Responded {
            response: rustx_events::runtime::interaction::InteractionResponse::Questionnaire {
                response,
            },
        },
    )
}

fn new_interaction_id(
    execution: &InteractionExecution,
) -> Result<InteractionId, InteractionFailure> {
    match execution {
        InteractionExecution::Attempt { .. } => Ok(InteractionId::generate()),
        InteractionExecution::Scheduled { run } => {
            let rustx_transcript::runtime::workflow::WorkflowRunOrigin::Scheduled { start_id } =
                &run.origin
            else {
                return Err(InteractionFailure::Invalid);
            };
            // The journal uses this prefix to find open interactions for the claimed start.
            Ok(InteractionId::new(format!(
                "scheduled:{start_id}:{}",
                InteractionId::generate()
            )))
        }
    }
}

fn requested_envelope(
    request: &InteractionRequest,
    subject: InteractionSubject,
    timestamp: DateTime<Utc>,
) -> RuntimeEventEnvelope {
    RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: interaction_requested_event_id(&request.id),
        sequence: 0,
        conversation_id: request.conversation_id.clone(),
        attempt_id: request.execution.attempt_id().cloned(),
        turn_id: request
            .execution
            .turn()
            .map(|turn| TurnId::new(turn.to_string())),
        timestamp,
        event: RuntimeEvent::InteractionRequested {
            interaction_id: request.id.clone(),
            subject,
        },
    }
}

fn settled_envelope(
    request: &InteractionRequest,
    settlement: InteractionSettlement,
    timestamp: DateTime<Utc>,
) -> RuntimeEventEnvelope {
    RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: interaction_settled_event_id(&request.id),
        sequence: 0,
        conversation_id: request.conversation_id.clone(),
        attempt_id: request.execution.attempt_id().cloned(),
        turn_id: request
            .execution
            .turn()
            .map(|turn| TurnId::new(turn.to_string())),
        timestamp,
        event: RuntimeEvent::InteractionSettled {
            interaction_id: request.id.clone(),
            settlement,
        },
    }
}

#[cfg(test)]
#[derive(Debug)]
pub(crate) struct RecordingInteractionAudit {
    conversation_id: ConversationId,
    state: Mutex<RecordingInteractionAuditState>,
}

#[cfg(test)]
#[derive(Debug, Default)]
struct RecordingInteractionAuditState {
    committed: Vec<RuntimeEventEnvelope>,
    fail_requested: bool,
    fail_settled: bool,
}

#[cfg(test)]
impl RecordingInteractionAudit {
    pub(crate) fn new(conversation_id: ConversationId) -> Arc<Self> {
        Arc::new(Self {
            conversation_id,
            state: Mutex::new(RecordingInteractionAuditState::default()),
        })
    }

    pub(crate) fn events(&self) -> Vec<RuntimeEvent> {
        self.state
            .lock()
            .expect("recording interaction audit lock")
            .committed
            .iter()
            .map(|envelope| envelope.event.clone())
            .collect()
    }

    pub(crate) fn committed(&self) -> Vec<RuntimeEventEnvelope> {
        self.state
            .lock()
            .expect("recording interaction audit lock")
            .committed
            .clone()
    }

    pub(crate) fn fail_next_requested(&self) {
        self.state
            .lock()
            .expect("recording interaction audit lock")
            .fail_requested = true;
    }

    pub(crate) fn fail_next_settled(&self) {
        self.state
            .lock()
            .expect("recording interaction audit lock")
            .fail_settled = true;
    }

    fn commit(
        &self,
        event: RuntimeEventEnvelope,
        fail: bool,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), rustx_session::StoreError> {
        let mut state = self.state.lock().expect("recording interaction audit lock");
        if fail {
            return Err(rustx_session::StoreError::Storage(
                "fault injected: interaction audit commit".to_owned(),
            ));
        }
        state.committed.push(event.clone());
        Ok((event, TranscriptCursor::new(state.committed.len() as u64)))
    }
}

#[cfg(test)]
impl ConversationInteractionAudit for RecordingInteractionAudit {
    fn conversation_id(&self) -> &ConversationId {
        &self.conversation_id
    }

    fn commit_interaction_requested(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), rustx_session::StoreError> {
        let fail = std::mem::take(
            &mut self
                .state
                .lock()
                .expect("recording interaction audit lock")
                .fail_requested,
        );
        self.commit(event, fail)
    }

    fn commit_interaction_settled(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), rustx_session::StoreError> {
        let fail = std::mem::take(
            &mut self
                .state
                .lock()
                .expect("recording interaction audit lock")
                .fail_settled,
        );
        self.commit(event, fail)
    }
}

#[derive(Clone)]
pub(crate) struct PendingHeadProof {
    pub cut: crate::runtime::identity::ObservationCollectionCut,
    pub head: Vec<(u64, Arc<PendingInteractionSource>)>,
    pub next_sequence: Option<u64>,
}

pub(crate) trait InteractionObserver: Send + Sync {
    fn on_pending(
        &self,
        source: &Arc<PendingInteractionSource>,
        audit: Option<&(RuntimeEventEnvelope, TranscriptCursor)>,
        proof: &PendingHeadProof,
    );
    fn on_settled(
        &self,
        interaction_id: &InteractionId,
        outcome: &InteractionOutcome,
        audit: Option<&(RuntimeEventEnvelope, TranscriptCursor)>,
        proof: &PendingHeadProof,
    );
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum InteractionRouteEvent {
    Requested(Box<crate::observation::interaction::ViewInteractionHeader>),
    Removed {
        interaction: InteractionRef,
    },
    Settled {
        interaction: InteractionRef,
        outcome: InteractionOutcome,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InteractionPublicationPermit {
    interaction: InteractionRef,
}

impl InteractionPublicationPermit {
    pub(crate) fn for_interaction(interaction: InteractionRef) -> Self {
        Self { interaction }
    }

    pub(crate) fn matches(&self, interaction: &InteractionRef) -> bool {
        self.interaction == *interaction
    }
}

pub(crate) trait InteractionRoute: Send + Sync {
    fn admit_publication(
        &self,
        interaction: InteractionRef,
    ) -> BoxFuture<'static, Result<InteractionPublicationPermit, InteractionAdmissionError>>;

    fn publish(
        &self,
        event: InteractionRouteEvent,
    ) -> BoxFuture<'static, Result<(), InteractionRouteError>>;

    #[cfg(test)]
    fn try_publish(&self, event: InteractionRouteEvent) -> Result<(), InteractionRouteError>;

    #[cfg(test)]
    fn try_admit_publication(
        &self,
        interaction: InteractionRef,
    ) -> Result<InteractionPublicationPermit, InteractionAdmissionError>;
}

#[cfg(test)]
pub(crate) trait TestInteractionRendezvous: Send + Sync {
    fn request_approval(
        &self,
        facts: ApprovalFacts,
        cancellation: ExecutionCancellation,
    ) -> BoxFuture<'_, InteractionOutcome>;
}

pub(crate) struct InteractionTicket {
    pub(crate) id: InteractionId,
    receiver: oneshot::Receiver<Result<WaiterPayload, InteractionFailure>>,
}

struct PublishedInteraction {
    ticket: InteractionTicket,
    source: Arc<PendingInteractionSource>,
}

impl core::fmt::Debug for InteractionTicket {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("InteractionTicket")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

struct WaiterPayload {
    outcome: InteractionOutcome,
    waiter_admission: Option<LifecycleAdmission>,
    settlement: Option<SettlementNotification>,
}

struct SettlementDelivery {
    transition: SettleTransition,
    sender: oneshot::Sender<Result<WaiterPayload, InteractionFailure>>,
    payload: WaiterPayload,
    route: Option<Arc<dyn InteractionRoute>>,
    route_event: Option<InteractionRouteEvent>,
    cancellation: ExecutionCancellation,
}

struct SettlementNotification {
    admission: Option<LifecycleAdmission>,
    observer: Option<Arc<dyn InteractionObserver>>,
    interaction_id: InteractionId,
    outcome: InteractionOutcome,
    audit: Option<(RuntimeEventEnvelope, TranscriptCursor)>,
    proof: PendingHeadProof,
}

impl SettlementNotification {
    fn complete(&mut self) {
        if let Some(observer) = self.observer.take() {
            observer.on_settled(
                &self.interaction_id,
                &self.outcome,
                self.audit.as_ref(),
                &self.proof,
            );
        }
        self.admission.take();
    }
}

impl Drop for WaiterPayload {
    fn drop(&mut self) {
        self.waiter_admission.take();
        if let Some(mut settlement) = self.settlement.take() {
            settlement.complete();
        }
    }
}

struct PendingInteraction {
    wait: Option<(NativeWait, Option<rustx_session::wait::ApprovalWait>)>,
    sequence: Option<u64>,
    source: Arc<PendingInteractionSource>,
    subject: InteractionSubject,
    cancellation: ExecutionCancellation,
    sender: oneshot::Sender<Result<WaiterPayload, InteractionFailure>>,
    admission: LifecycleAdmission,
}

/// Test-only gate at the exact point after the terminal transition has
/// removed a pending entry but before its waiter is notified. It makes the
/// response-vs-cancellation interleaving observable without changing the
/// production state machine.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct InteractionSettleGate {
    state: Mutex<InteractionSettleGateState>,
    condvar: std::sync::Condvar,
}

#[cfg(test)]
#[derive(Debug, Default)]
struct InteractionSettleGateState {
    armed: bool,
    entered: bool,
    released: bool,
}

#[cfg(test)]
impl InteractionSettleGate {
    pub(crate) fn arm(&self) {
        let mut state = self.state.lock().expect("interaction gate lock");
        state.armed = true;
        state.entered = false;
        state.released = false;
    }

    fn enter(&self) {
        let mut state = self.state.lock().expect("interaction gate lock");
        if !state.armed {
            return;
        }
        state.entered = true;
        self.condvar.notify_all();
        while !state.released {
            state = self.condvar.wait(state).expect("interaction gate wait");
        }
        state.armed = false;
    }

    pub(crate) fn wait_entered(&self) {
        let mut state = self.state.lock().expect("interaction gate lock");
        while !state.entered {
            state = self.condvar.wait(state).expect("interaction gate wait");
        }
    }

    pub(crate) fn release(&self) {
        let mut state = self.state.lock().expect("interaction gate lock");
        state.released = true;
        self.condvar.notify_all();
    }
}

#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct InteractionWaitCancellationGate {
    state: Mutex<InteractionWaitCancellationGateState>,
    condvar: std::sync::Condvar,
}

#[cfg(test)]
#[derive(Debug, Default)]
struct InteractionWaitCancellationGateState {
    armed: bool,
    entered: bool,
    released: bool,
}

#[cfg(test)]
impl InteractionWaitCancellationGate {
    pub(crate) fn arm(&self) {
        let mut state = self.state.lock().expect("interaction waiter gate lock");
        state.armed = true;
        state.entered = false;
        state.released = false;
    }

    fn enter(&self) {
        let mut state = self.state.lock().expect("interaction waiter gate lock");
        if !state.armed {
            return;
        }
        state.entered = true;
        self.condvar.notify_all();
        while !state.released {
            state = self
                .condvar
                .wait(state)
                .expect("interaction waiter gate wait");
        }
        state.armed = false;
    }

    pub(crate) fn wait_entered(&self) {
        let mut state = self.state.lock().expect("interaction waiter gate lock");
        while !state.entered {
            state = self
                .condvar
                .wait(state)
                .expect("interaction waiter gate wait");
        }
    }

    pub(crate) fn release(&self) {
        let mut state = self.state.lock().expect("interaction waiter gate lock");
        state.released = true;
        self.condvar.notify_all();
    }
}

#[derive(Default)]
struct CoordinatorState {
    pending: BTreeMap<InteractionId, PendingInteraction>,
    pending_order: BTreeMap<u64, InteractionId>,
    next_pending_sequence: u64,
    observation_generation: u64,
    provider_available: bool,
}

impl CoordinatorState {
    fn observation_cut(&self) -> crate::runtime::identity::ObservationCollectionCut {
        crate::runtime::identity::ObservationCollectionCut {
            generation: self.observation_generation,
            total: self.pending.len() as u64,
        }
    }
    fn head_proof(&self) -> PendingHeadProof {
        PendingHeadProof {
            cut: self.observation_cut(),
            head: self
                .pending_order
                .iter()
                .take(if self.observation_generation == u64::MAX {
                    0
                } else {
                    32
                })
                .map(|(sequence, id)| (*sequence, self.pending[id].source.clone()))
                .collect(),
            next_sequence: self.pending_order.keys().nth(32).copied(),
        }
    }
    fn remove_pending(&mut self, id: &InteractionId) -> Option<PendingInteraction> {
        let pending = self.pending.remove(id)?;
        if let Some(sequence) = pending.sequence {
            self.pending_order.remove(&sequence);
        }
        self.observation_generation = self.observation_generation.saturating_add(1);
        Some(pending)
    }
}

pub(crate) struct InteractionCoordinator {
    #[cfg(test)]
    pub(crate) pending_published: tokio::sync::Notify,
    conversation_id: ConversationId,
    lifecycle: ConversationLifecycle,
    audit: Arc<dyn ConversationInteractionAudit>,
    state: Mutex<CoordinatorState>,
    observer: Mutex<Option<Arc<dyn InteractionObserver>>>,
    route: Mutex<Option<Arc<dyn InteractionRoute>>>,
    #[cfg(test)]
    settle_gate: Mutex<Option<Arc<InteractionSettleGate>>>,
    #[cfg(test)]
    before_settle_gate: Mutex<Option<Arc<InteractionSettleGate>>>,
    #[cfg(test)]
    wait_cancellation_gate: Mutex<Option<Arc<InteractionWaitCancellationGate>>>,
}

/// The bounded runtime Questionnaire capability bound to one Agent Loop
/// attempt.
///
/// This is intentionally a concrete crate-private value rather than a public
/// generic interaction trait. It carries only the attempt identity, a read-only
/// execution-cancellation view, and the one conversation-owned coordinator.
/// Its sole operation is to publish and await a Questionnaire; it cannot request
/// cancellation, arbitrate model-turn start, settle Approval, or mutate
/// canonical history.
///
/// # Two consumers, one mechanism (Issue #242)
///
/// It is no longer exclusive to the native `ask_user_question` tool. The MCP adapter's
/// multi-round-trip (SEP-2322) elicitation path consumes the *same* capability
/// so that a server-driven `input_required` round becomes an ordinary
/// runtime-owned Questionnaire instead of a second pending-user state machine:
///
/// ```text
///                InteractionCoordinator          (one owner)
///                        ^
///                        |
///              QuestionnaireRequester            (crate-private, bounded)
///                   |          |
///              ask_user_question     MCP MRTR elicitation
/// ```
///
/// Both consumers are rustX-owned code inside this crate. The capability is
/// reachable only through the crate-private
/// [`ToolExecutionContext`](crate::tools::executor::ToolExecutionContext)
/// seam, so a third-party `ToolExecutor` still cannot acquire any interaction
/// authority.
#[derive(Clone)]
pub(crate) struct QuestionnaireRequester {
    coordinator: Arc<InteractionCoordinator>,
    execution: InteractionExecution,
    cancellation: ExecutionCancellation,
}

impl QuestionnaireRequester {
    pub(crate) fn for_execution(
        coordinator: Arc<InteractionCoordinator>,
        execution: InteractionExecution,
        cancellation: ExecutionCancellation,
    ) -> Self {
        Self {
            coordinator,
            execution,
            cancellation,
        }
    }

    pub(crate) fn with_cancellation(&self, cancellation: ExecutionCancellation) -> Self {
        Self {
            cancellation,
            ..self.clone()
        }
    }

    pub(crate) fn new(
        coordinator: Arc<InteractionCoordinator>,
        attempt_id: AttemptId,
        cancellation: ExecutionCancellation,
        turn: u32,
    ) -> Self {
        Self {
            coordinator,
            execution: rustx_events::runtime::interaction::InteractionExecution::Attempt {
                attempt_id,
                turn,
            },
            cancellation,
        }
    }

    pub(crate) async fn request_questionnaire(
        &self,
        facts: QuestionnaireFacts,
    ) -> Result<InteractionOutcome, InteractionFailure> {
        if facts.validate().is_err() {
            return Err(rustx_events::runtime::interaction::InteractionFailure::Invalid);
        }
        let result = self
            .coordinator
            .request_questionnaire(self.execution.clone(), facts, self.cancellation.clone())
            .await;
        if let Err(failure) = result
            && !failure.is_unavailable()
        {
            self.cancellation.mark_interaction_failure();
        }
        result
    }
}

impl core::fmt::Debug for InteractionCoordinator {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("InteractionCoordinator")
            .field("conversation_id", &self.conversation_id)
            .field("provider_available", &self.provider_available())
            .field("pending", &self.pending_count())
            .finish_non_exhaustive()
    }
}

impl InteractionCoordinator {
    pub(crate) fn wait_activity_ready(&self) {
        drop(self.state.lock().expect("interaction state"));
    }
    pub(crate) fn with_activity_waits<T>(&self, read: impl FnOnce((bool, bool)) -> T) -> Option<T> {
        let state = self.state.try_lock().ok()?;
        let waits = state
            .pending
            .values()
            .fold((false, false), |(approval, user), pending| {
                match pending.source.request().kind {
                    rustx_events::runtime::interaction::InteractionKind::Approval { .. } => {
                        (true, user)
                    }
                    rustx_events::runtime::interaction::InteractionKind::Questionnaire {
                        ..
                    }
                    | rustx_events::runtime::interaction::InteractionKind::Review { .. } => {
                        (approval, true)
                    }
                }
            });
        let result = read(waits);
        drop(state);
        Some(result)
    }

    pub(crate) fn scheduled_scope_is_pending(
        &self,
        id: &rustx_transcript::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId,
    ) -> bool {
        self.state.lock().expect("interaction state").pending.values().any(|pending|matches!(&pending.source.request().execution,rustx_events::runtime::interaction::InteractionExecution::Scheduled{run} if matches!(&run.origin,rustx_transcript::runtime::workflow::WorkflowRunOrigin::Scheduled{start_id} if start_id==id)))
    }

    #[must_use]
    pub(crate) fn new(
        conversation_id: ConversationId,
        lifecycle: ConversationLifecycle,
        audit: Arc<dyn ConversationInteractionAudit>,
    ) -> Self {
        debug_assert_eq!(
            audit.conversation_id(),
            &conversation_id,
            "the interaction audit capability serves one conversation"
        );
        Self {
            conversation_id,
            lifecycle,
            audit,
            #[cfg(test)]
            pending_published: tokio::sync::Notify::new(),
            state: Mutex::new(CoordinatorState::default()),
            observer: Mutex::new(None),
            route: Mutex::new(None),
            #[cfg(test)]
            settle_gate: Mutex::new(None),
            #[cfg(test)]
            before_settle_gate: Mutex::new(None),
            #[cfg(test)]
            wait_cancellation_gate: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub(crate) fn install_before_settle_gate(&self, gate: Arc<InteractionSettleGate>) {
        *self
            .before_settle_gate
            .lock()
            .expect("before settlement gate") = Some(gate);
    }

    #[cfg(test)]
    pub(crate) fn install_settle_gate(&self, gate: Arc<InteractionSettleGate>) {
        *self.settle_gate.lock().expect("interaction gate lock") = Some(gate);
    }

    #[cfg(test)]
    pub(crate) fn install_wait_cancellation_gate(
        &self,
        gate: Arc<InteractionWaitCancellationGate>,
    ) {
        *self
            .wait_cancellation_gate
            .lock()
            .expect("interaction waiter gate lock") = Some(gate);
    }

    #[cfg(test)]
    fn park_after_terminal_transition(&self) {
        let gate = self
            .settle_gate
            .lock()
            .expect("interaction gate lock")
            .take();
        if let Some(gate) = gate {
            gate.enter();
        }
    }

    #[cfg(test)]
    fn park_before_waiter_cancellation(&self) {
        let gate = self
            .wait_cancellation_gate
            .lock()
            .expect("interaction waiter gate lock")
            .take();
        if let Some(gate) = gate {
            gate.enter();
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn conversation_id(&self) -> &ConversationId {
        &self.conversation_id
    }

    pub(crate) fn install_observer(&self, observer: Arc<dyn InteractionObserver>) {
        let mut installed = self.observer.lock().expect("interaction observer poisoned");
        debug_assert!(installed.is_none(), "one interaction observer only");
        *installed = Some(observer);
    }

    pub(crate) fn install_route(&self, route: Arc<dyn InteractionRoute>) {
        let mut installed = self.route.lock().expect("interaction route poisoned");
        debug_assert!(installed.is_none(), "one interaction route only");
        *installed = Some(route);
    }

    pub(crate) fn set_provider_available(&self, available: bool) {
        self.state
            .lock()
            .expect("interaction state poisoned")
            .provider_available = available;
    }

    #[must_use]
    pub(crate) fn provider_available(&self) -> bool {
        self.state
            .lock()
            .expect("interaction state poisoned")
            .provider_available
    }

    #[cfg(test)]
    fn publish_approval_with_cancellation(
        &self,
        attempt_id: AttemptId,
        facts: ApprovalFacts,
        cancellation: &ExecutionCancellation,
    ) -> Result<InteractionTicket, InteractionFailure> {
        let execution = rustx_events::runtime::interaction::InteractionExecution::Attempt {
            attempt_id,
            turn: 3,
        };
        let id = InteractionId::generate();
        let (request, subject) =
            facts.into_published(self.conversation_id.clone(), execution, id.clone());
        self.publish(request, subject, cancellation)
    }

    #[cfg(test)]
    fn publish_questionnaire_with_cancellation(
        &self,
        attempt_id: AttemptId,
        facts: QuestionnaireFacts,
        cancellation: &ExecutionCancellation,
    ) -> Result<InteractionTicket, InteractionFailure> {
        let execution = rustx_events::runtime::interaction::InteractionExecution::Attempt {
            attempt_id,
            turn: 4,
        };
        let id = InteractionId::generate();
        let (request, subject) =
            facts.into_published(self.conversation_id.clone(), execution, id.clone());
        self.publish(request, subject, cancellation)
    }

    /// The asynchronous publication path used by live child conversations.
    /// Root publication admission is established before the requested audit
    /// and originating pending entry are committed. The route permit is the
    /// publication frontier; a later provider-detach notification cannot
    /// revoke it. A reliable route failure after that frontier removes the
    /// live waiter fail-closed; it never leaves an unanswered orphan in the
    /// coordinator.
    async fn publish_async(
        &self,
        restored: bool,
        request: InteractionRequest,
        subject: InteractionSubject,
        cancellation: &ExecutionCancellation,
    ) -> Result<InteractionTicket, InteractionFailure> {
        if validate_interaction_subject(&subject).is_err() {
            return Err(rustx_events::runtime::interaction::InteractionFailure::Invalid);
        }
        let route = self
            .route
            .lock()
            .expect("interaction route poisoned")
            .clone();
        let interaction = request.interaction_ref();
        let publication_admitted = if let Some(route) = route.as_ref() {
            let permit = route
                .admit_publication(interaction.clone())
                .await
                .map_err(rustx_events::runtime::interaction::InteractionFailure::from)?;
            if !permit.matches(&interaction) {
                return Err(rustx_events::runtime::interaction::InteractionFailure::ControlLost);
            }
            true
        } else {
            false
        };
        let published = self.publish_inner(
            restored,
            request,
            subject,
            cancellation,
            publication_admitted,
        )?;
        if let Some(route) = route
            && let Err(error) = route
                .publish(InteractionRouteEvent::Requested(Box::new(
                    published.source.header().clone(),
                )))
                .await
        {
            self.abandon_after_control_failure(&published.ticket.id, cancellation);
            return Err(error.into());
        }
        Ok(published.ticket)
    }

    #[cfg(test)]
    fn publish(
        &self,
        request: InteractionRequest,
        subject: InteractionSubject,
        cancellation: &ExecutionCancellation,
    ) -> Result<InteractionTicket, InteractionFailure> {
        if validate_interaction_subject(&subject).is_err() {
            return Err(rustx_events::runtime::interaction::InteractionFailure::Invalid);
        }
        let route = self
            .route
            .lock()
            .expect("interaction route poisoned")
            .clone();
        let interaction = request.interaction_ref();
        let publication_admitted = if let Some(route) = route.as_ref() {
            let permit = route
                .try_admit_publication(interaction.clone())
                .map_err(rustx_events::runtime::interaction::InteractionFailure::from)?;
            if !permit.matches(&interaction) {
                return Err(rustx_events::runtime::interaction::InteractionFailure::ControlLost);
            }
            true
        } else {
            false
        };
        let published =
            self.publish_inner(false, request, subject, cancellation, publication_admitted)?;
        if let Some(route) = route
            && let Err(error) = route.try_publish(InteractionRouteEvent::Requested(Box::new(
                published.source.header().clone(),
            )))
        {
            self.abandon_after_control_failure(&published.ticket.id, cancellation);
            return Err(error.into());
        }
        Ok(published.ticket)
    }

    fn publish_inner(
        &self,
        restored: bool,
        request: InteractionRequest,
        subject: InteractionSubject,
        cancellation: &ExecutionCancellation,
        publication_admitted: bool,
    ) -> Result<PublishedInteraction, InteractionFailure> {
        #[cfg(test)]
        rustx_transcript::static_effects::observe(
            rustx_transcript::static_effects::Effect::Interaction,
        );
        let source = PendingInteractionSource::new(request);
        let id = source.request().id.clone();
        let (sender, receiver) = oneshot::channel();
        self.lifecycle
            .admit_running_commit(|admission| {
                let mut state = self.state.lock().expect("interaction state poisoned");
                if !publication_admitted && !state.provider_available && !restored {
                    return Err(rustx_events::runtime::interaction::InteractionFailure::Unavailable);
                }
                if state.pending.contains_key(&id) {
                    return Err(rustx_events::runtime::interaction::InteractionFailure::Invalid);
                }
                let wait = match &subject {
                    InteractionSubject::Approval { invocation_id, .. } => {
                        NativeWait::current(invocation_id).filter(|wait| wait.approval.is_some())
                    }
                    InteractionSubject::Questionnaire {
                        invocation_id,
                        requester,
                        ..
                    } if requester.origin == ToolOrigin::Builtin => {
                        NativeWait::current(invocation_id)
                    }
                    _ => None,
                };
                let wait = if let Some(wait) = wait {
                    let approval = if let Some(intent) = &wait.approval {
                        // The audit only fingerprints canonical arguments. Pin the
                        // complete review, including cwd and permission mode.
                        let digest = interaction_arguments_digest(&serde_json::json!((source.request(), &subject)));
                        if wait.previous_approval.as_ref().is_some_and(|old| old.id != id || old.digest != digest) {
                            return Err(InteractionFailure::Invalid);
                        }
                        let InteractionSubject::Approval { reason, .. } = &subject else {
                            return Err(InteractionFailure::Invalid);
                        };
                        Some(rustx_session::wait::ApprovalWait {
                            id: id.clone(), intent: (**intent).clone(), digest, reason: reason.clone(),
                        })
                    } else {
                        None
                    };
                    Some((wait, approval))
                } else {
                    None
                };
                let audit = if restored {
                    None
                } else {
                    let event = requested_envelope(source.request(), subject.clone(), Utc::now());
                    Some(
                        match &wait {
                            Some((wait, approval)) => wait.store.commit_native_interaction(&wait.owner, approval.clone(), event),
                            None => self.audit.commit_interaction_requested(event),
                        }
                        .map_err(|_| rustx_events::runtime::interaction::InteractionFailure::PublicationFailed)?,
                    )
                };
                let sequence = (state.next_pending_sequence < 4_503_599_627_370_495)
                    .then_some(state.next_pending_sequence);
                if let Some(sequence) = sequence {
                    state.next_pending_sequence = sequence + 1;
                    state.pending_order.insert(sequence, id.clone());
                } else {
                    state.observation_generation = u64::MAX;
                }
                state.observation_generation = state.observation_generation.saturating_add(1);
                let previous = state.pending.insert(
                    id.clone(),
                    PendingInteraction {
                        wait,
                        sequence,
                        source: source.clone(),
                        subject,
                        cancellation: cancellation.clone(),
                        sender,
                        admission,
                    },
                );
                debug_assert!(previous.is_none(), "interaction identity was reused");
                self.notify_pending(
                    &state.pending[&id].source,
                    audit.as_ref(),
                    &state.head_proof(),
                );
                drop(state);
                Ok(PublishedInteraction {
                    ticket: InteractionTicket { id, receiver },
                    source,
                })
            })
            .map_err(|_| {
                if publication_admitted || self.provider_available() {
                    rustx_events::runtime::interaction::InteractionFailure::PublicationFailed
                } else {
                    rustx_events::runtime::interaction::InteractionFailure::Unavailable
                }
            })?
    }

    #[cfg(test)]
    fn publish_approval(
        &self,
        attempt_id: AttemptId,
        facts: ApprovalFacts,
    ) -> Result<InteractionTicket, InteractionFailure> {
        let owner =
            rustx_host::cancellation::AgentCancellation::new(CancellationReason::UserRequested);
        let cancellation = owner.execution_cancellation();
        self.publish_approval_with_cancellation(attempt_id, facts, &cancellation)
    }

    async fn publish_approval_async(
        &self,
        execution: InteractionExecution,
        facts: ApprovalFacts,
        cancellation: &ExecutionCancellation,
    ) -> Result<InteractionTicket, InteractionFailure> {
        let previous = NativeWait::pending_approval(&facts.invocation_id).map(|old| old.id.clone());
        let restored = previous.is_some();
        let id = match previous {
            Some(id) => id,
            None => new_interaction_id(&execution)?,
        };
        let (request, subject) = facts.into_published(self.conversation_id.clone(), execution, id);
        self.publish_async(restored, request, subject, cancellation)
            .await
    }

    pub(crate) async fn request_review(
        &self,
        review: rustx_events::review::ReviewSpecification,
        execution: InteractionExecution,
        cancellation: ExecutionCancellation,
    ) -> Result<InteractionOutcome, InteractionFailure> {
        let valid = match &execution {
            rustx_events::runtime::interaction::InteractionExecution::Attempt {
                attempt_id,
                ..
            } => review.instance.block.run.origin.attempt_id() == Some(attempt_id),
            rustx_events::runtime::interaction::InteractionExecution::Scheduled { run } => {
                run == &review.instance.block.run
            }
        };
        if !valid || review.instance.block.run.conversation_id != self.conversation_id {
            return Err(rustx_events::runtime::interaction::InteractionFailure::Invalid);
        }
        let id = new_interaction_id(&execution)?;
        let subject = InteractionSubject::Review {
            review: review.clone(),
        };
        let request = InteractionRequest {
            id,
            conversation_id: self.conversation_id.clone(),
            execution,
            kind: rustx_events::runtime::interaction::InteractionKind::Review {
                subject_digest: review.digest(),
                review,
            },
        };
        let ticket = self
            .publish_async(false, request, subject, &cancellation)
            .await?;
        self.wait_result(ticket, cancellation).await
    }

    pub(crate) async fn request_approval(
        &self,
        execution: InteractionExecution,
        facts: ApprovalFacts,
        cancellation: ExecutionCancellation,
    ) -> Result<InteractionOutcome, InteractionFailure> {
        let wait = NativeWait::current(&facts.invocation_id);
        let ticket = self
            .publish_approval_async(execution, facts, &cancellation)
            .await?;
        let _registration = wait.as_ref().map(NativeWait::ready);
        self.wait_result(ticket, cancellation).await
    }

    pub(crate) async fn request_questionnaire(
        &self,
        execution: InteractionExecution,
        facts: QuestionnaireFacts,
        cancellation: ExecutionCancellation,
    ) -> Result<InteractionOutcome, InteractionFailure> {
        let wait = NativeWait::current(&facts.invocation_id)
            .filter(|_| facts.requester.origin == ToolOrigin::Builtin);
        let previous = wait
            .as_ref()
            .map(|wait| wait.store.questionnaire(&wait.owner))
            .transpose()
            .map_err(|_| rustx_events::runtime::interaction::InteractionFailure::AuditFailed)?
            .flatten();
        let id = match &previous {
            Some(receipt) => match &receipt.requested.0.event {
                RuntimeEvent::InteractionRequested { interaction_id, .. } => interaction_id.clone(),
                _ => return Err(rustx_events::runtime::interaction::InteractionFailure::Invalid),
            },
            None => new_interaction_id(&execution)?,
        };
        let (request, subject) = facts.into_published(self.conversation_id.clone(), execution, id);
        let restored = if let Some(receipt) = previous {
            let (event, _) = receipt.requested;
            let expected = requested_envelope(&request, subject.clone(), event.timestamp);
            if expected.event != event.event
                || expected.conversation_id != event.conversation_id
                || expected.attempt_id != event.attempt_id
                || expected.turn_id != event.turn_id
            {
                return Err(rustx_events::runtime::interaction::InteractionFailure::Invalid);
            }
            if let Some(settlement) = receipt.settlement {
                return questionnaire_outcome(settlement);
            }
            if cancellation.is_cancelled()
                && let Some(wait) = &wait
            {
                let outcome = rustx_events::runtime::interaction::InteractionOutcome::interrupted(
                    &cancellation,
                );
                let event = settled_envelope(&request, audit_settlement(&outcome), Utc::now());
                wait.store
                    .commit_native_interaction(&wait.owner, None, event)
                    .map_err(|_| {
                        rustx_events::runtime::interaction::InteractionFailure::AuditFailed
                    })?;
                return Ok(outcome);
            }
            true
        } else {
            false
        };
        let ticket = self
            .publish_async(restored, request, subject, &cancellation)
            .await?;
        let _registration = wait.as_ref().map(NativeWait::ready);
        self.wait_result(ticket, cancellation).await
    }

    async fn wait_result(
        &self,
        ticket: InteractionTicket,
        cancellation: ExecutionCancellation,
    ) -> Result<InteractionOutcome, InteractionFailure> {
        let InteractionTicket { id, mut receiver } = ticket;
        let payload = tokio::select! {
            biased;
            payload = &mut receiver => match payload {
                Ok(Ok(payload)) => Ok(payload),
                Ok(Err(failure)) => Err(failure),
                Err(_) => Err(rustx_events::runtime::interaction::InteractionFailure::ControlLost),
            },
            () = cancellation.cancelled() => {
                #[cfg(test)]
                self.park_before_waiter_cancellation();
                if let Ok(delivery) = self.begin_settle(&id, rustx_events::runtime::interaction::InteractionOutcome::interrupted(&cancellation), false) {
                    let _ = self.deliver_async(delivery).await;
                }
                match receiver.await {
                    Ok(Ok(payload)) => Ok(payload),
                    Ok(Err(failure)) => Err(failure),
                    Err(_) => Err(rustx_events::runtime::interaction::InteractionFailure::ControlLost),
                }
            }
        };
        match payload {
            Ok(payload) => {
                let outcome = payload.outcome.clone();
                drop(payload);
                Ok(outcome)
            }
            Err(failure) => Err(failure),
        }
    }

    #[cfg(test)]
    async fn wait(
        &self,
        ticket: InteractionTicket,
        cancellation: ExecutionCancellation,
    ) -> InteractionOutcome {
        self.wait_result(ticket, cancellation)
            .await
            .expect("the published interaction settles with an outcome")
    }

    #[cfg(test)]
    pub(crate) fn respond(
        &self,
        interaction_id: &InteractionId,
        response: InteractionResponse,
    ) -> Result<(), InteractionError> {
        let outcome =
            rustx_events::runtime::interaction::InteractionOutcome::Responded { response };
        let delivery = self.begin_settle(interaction_id, outcome, true)?;
        let transition = delivery.transition;
        let delivery_result = self.deliver_sync(delivery);
        if transition.cancellation_won {
            return Err(InteractionError::NotPending {
                interaction_id: interaction_id.clone(),
            });
        }
        if let Err(failure) = delivery_result {
            return Err(match failure {
                rustx_events::runtime::interaction::InteractionFailure::AuditFailed => {
                    InteractionError::AuditFailed {
                        interaction_id: interaction_id.clone(),
                    }
                }
                rustx_events::runtime::interaction::InteractionFailure::ControlLost
                | rustx_events::runtime::interaction::InteractionFailure::Unavailable
                | rustx_events::runtime::interaction::InteractionFailure::Invalid
                | rustx_events::runtime::interaction::InteractionFailure::PublicationFailed => {
                    InteractionError::ControlLost {
                        interaction_id: interaction_id.clone(),
                    }
                }
            });
        }
        if !transition.audit_committed {
            return Err(InteractionError::AuditFailed {
                interaction_id: interaction_id.clone(),
            });
        }
        Ok(())
    }

    pub(crate) async fn respond_async(
        &self,
        interaction_id: &InteractionId,
        response: InteractionResponse,
    ) -> Result<(), InteractionError> {
        let outcome = rustx_events::runtime::interaction::InteractionOutcome::Responded {
            response: response.clone(),
        };
        {
            let state = self.state.lock().expect("interaction state");
            let pending =
                state
                    .pending
                    .get(interaction_id)
                    .ok_or_else(|| InteractionError::NotPending {
                        interaction_id: interaction_id.clone(),
                    })?;
            if !pending.cancellation.is_cancelled() {
                validate_response_for(&pending.subject, &response)?;
            }
        }
        let delivery = self.begin_settle(interaction_id, outcome, true)?;
        let transition = delivery.transition;
        let delivery_result = self.deliver_async(delivery).await;
        if transition.cancellation_won {
            return Err(InteractionError::NotPending {
                interaction_id: interaction_id.clone(),
            });
        }
        if let Err(failure) = delivery_result {
            return Err(match failure {
                rustx_events::runtime::interaction::InteractionFailure::AuditFailed => {
                    InteractionError::AuditFailed {
                        interaction_id: interaction_id.clone(),
                    }
                }
                rustx_events::runtime::interaction::InteractionFailure::ControlLost
                | rustx_events::runtime::interaction::InteractionFailure::Unavailable
                | rustx_events::runtime::interaction::InteractionFailure::Invalid
                | rustx_events::runtime::interaction::InteractionFailure::PublicationFailed => {
                    InteractionError::ControlLost {
                        interaction_id: interaction_id.clone(),
                    }
                }
            });
        }
        if !transition.audit_committed {
            return Err(InteractionError::AuditFailed {
                interaction_id: interaction_id.clone(),
            });
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn cancel(
        &self,
        interaction_id: &InteractionId,
        reason: CancellationReason,
    ) -> Result<(), InteractionError> {
        self.settle(
            interaction_id,
            rustx_events::runtime::interaction::InteractionOutcome::Cancelled { reason },
            false,
        )
        .map(|_| ())
    }

    pub(crate) async fn cancel_async(
        &self,
        interaction_id: &InteractionId,
        reason: CancellationReason,
    ) -> Result<(), InteractionError> {
        let delivery = self.begin_settle(
            interaction_id,
            rustx_events::runtime::interaction::InteractionOutcome::Cancelled { reason },
            false,
        )?;
        self.deliver_async(delivery)
            .await
            .map_err(|failure| match failure {
                rustx_events::runtime::interaction::InteractionFailure::AuditFailed => {
                    InteractionError::AuditFailed {
                        interaction_id: interaction_id.clone(),
                    }
                }
                rustx_events::runtime::interaction::InteractionFailure::ControlLost
                | rustx_events::runtime::interaction::InteractionFailure::Unavailable
                | rustx_events::runtime::interaction::InteractionFailure::Invalid
                | rustx_events::runtime::interaction::InteractionFailure::PublicationFailed => {
                    InteractionError::ControlLost {
                        interaction_id: interaction_id.clone(),
                    }
                }
            })
    }

    #[cfg(test)]
    pub(crate) fn cancel_pending(&self, reason: CancellationReason) {
        let ids: Vec<_> = {
            let state = self.state.lock().expect("interaction state poisoned");
            state.pending.keys().cloned().collect()
        };
        for id in ids {
            let _ = self.cancel(&id, reason);
        }
    }

    pub(crate) async fn cancel_pending_async(&self, reason: CancellationReason) {
        let ids: Vec<_> = {
            let state = self.state.lock().expect("interaction state poisoned");
            state.pending.keys().cloned().collect()
        };
        for id in ids {
            let _ = self.cancel_async(&id, reason).await;
        }
    }

    pub(crate) fn abandon_after_parent_loss(&self) {
        let pending = {
            let mut state = self.state.lock().expect("interaction state poisoned");
            state.pending_order.clear();
            state.observation_generation = state.observation_generation.saturating_add(1);
            std::mem::take(&mut state.pending)
        };
        for (_, pending) in pending {
            let _ = pending.sender.send(Err(
                rustx_events::runtime::interaction::InteractionFailure::ControlLost,
            ));
        }
    }

    #[must_use]
    #[cfg(test)]
    pub(crate) fn pending_snapshot(&self) -> Vec<InteractionRequest> {
        let state = self.state.lock().expect("interaction state poisoned");
        state
            .pending
            .values()
            .map(|pending| pending.source.request().clone())
            .collect()
    }

    pub(crate) fn observation_source(
        &self,
        interaction: &InteractionRef,
    ) -> Option<Arc<PendingInteractionSource>> {
        if interaction.conversation_id != self.conversation_id {
            return None;
        }
        self.state
            .lock()
            .expect("interaction state poisoned")
            .pending
            .get(&interaction.interaction_id)
            .map(|pending| pending.source.clone())
    }
    pub(crate) fn with_pending_header<T>(
        &self,
        interaction: &InteractionRef,
        publish: impl FnOnce(&crate::observation::interaction::ViewInteractionHeader) -> T,
    ) -> Option<T> {
        if interaction.conversation_id != self.conversation_id {
            return None;
        }
        let state = self.state.lock().expect("interaction state");
        let pending = state.pending.get(&interaction.interaction_id)?;
        let mut header = pending.source.header().clone();
        header.source_offset = pending.sequence? * 2;
        pending.cancellation.with_active(|| publish(&header))
    }
    pub(crate) fn callback_headers(
        &self,
        limit: usize,
    ) -> Vec<crate::observation::interaction::ViewInteractionHeader> {
        let state = self.state.lock().expect("interaction state");
        state
            .pending_order
            .iter()
            .take(limit)
            .map(|(sequence, id)| {
                let mut header = state.pending[id].source.header().clone();
                header.source_offset = sequence * 2;
                header
            })
            .collect()
    }
    pub(crate) fn observation_head(&self) -> PendingHeadProof {
        self.state
            .lock()
            .expect("interaction state poisoned")
            .head_proof()
    }
    pub(crate) fn observation_page(
        &self,
        cut: crate::runtime::identity::ObservationCollectionCut,
        after: Option<u64>,
        limit: usize,
    ) -> Result<PendingHeadProof, crate::runtime::identity::ObservationCollectionReadError> {
        if limit == 0 || limit > 32 {
            return Err(
                crate::runtime::identity::ObservationCollectionReadError::InvalidRequest(
                    "invalid pending head bound",
                ),
            );
        }
        let state = self.state.lock().expect("interaction state poisoned");
        cut.validate_current(state.observation_cut())?;
        let start = after.map_or(std::ops::Bound::Unbounded, std::ops::Bound::Excluded);
        let next_sequence = state
            .pending_order
            .range((start, std::ops::Bound::Unbounded))
            .nth(limit)
            .map(|(sequence, _)| *sequence);
        let head = state
            .pending_order
            .range((start, std::ops::Bound::Unbounded))
            .take(limit)
            .map(|(sequence, id)| (*sequence, state.pending[id].source.clone()))
            .collect();
        Ok(PendingHeadProof {
            cut,
            head,
            next_sequence,
        })
    }

    #[must_use]
    pub(crate) fn pending_count(&self) -> usize {
        self.state
            .lock()
            .expect("interaction state poisoned")
            .pending
            .len()
    }

    #[cfg(test)]
    fn settle(
        &self,
        interaction_id: &InteractionId,
        outcome: InteractionOutcome,
        validate_response: bool,
    ) -> Result<SettleTransition, InteractionError> {
        let delivery = self.begin_settle(interaction_id, outcome, validate_response)?;
        let transition = delivery.transition;
        self.deliver_sync(delivery)
            .map_err(|failure| match failure {
                rustx_events::runtime::interaction::InteractionFailure::AuditFailed => {
                    InteractionError::AuditFailed {
                        interaction_id: interaction_id.clone(),
                    }
                }
                rustx_events::runtime::interaction::InteractionFailure::ControlLost
                | rustx_events::runtime::interaction::InteractionFailure::Unavailable
                | rustx_events::runtime::interaction::InteractionFailure::Invalid
                | rustx_events::runtime::interaction::InteractionFailure::PublicationFailed => {
                    InteractionError::ControlLost {
                        interaction_id: interaction_id.clone(),
                    }
                }
            })?;
        Ok(transition)
    }

    fn begin_settle(
        &self,
        interaction_id: &InteractionId,
        mut outcome: InteractionOutcome,
        validate_response: bool,
    ) -> Result<SettlementDelivery, InteractionError> {
        #[cfg(test)]
        {
            let gate = self
                .before_settle_gate
                .lock()
                .expect("before settlement gate")
                .take();
            if let Some(gate) = gate {
                gate.enter();
            }
        }
        let settlement_admission =
            self.lifecycle
                .try_enter_settlement()
                .map_err(|_| InteractionError::NotPending {
                    interaction_id: interaction_id.clone(),
                })?;
        let mut state = self.state.lock().expect("interaction state poisoned");
        let Some(pending) = state.pending.get(interaction_id) else {
            drop(settlement_admission);
            return Err(InteractionError::NotPending {
                interaction_id: interaction_id.clone(),
            });
        };
        let cancellation_won = validate_response && pending.cancellation.is_cancelled();
        if cancellation_won {
            outcome = rustx_events::runtime::interaction::InteractionOutcome::interrupted(
                &pending.cancellation,
            );
        }
        if validate_response
            && let rustx_events::runtime::interaction::InteractionOutcome::Responded { response } =
                &mut outcome
        {
            *response = validate_response_for(&pending.subject, response)?;
        }
        let pending = state
            .remove_pending(interaction_id)
            .expect("pending entry existed under the same lock");
        // Durable-before-release (Issue #109): the one terminal transition is
        // committed to the audit plane before the semantic waiter is notified
        // and before the responding client is told the response was accepted.
        // For Approval this is exactly what keeps
        // `InteractionSettled(Approved)` ahead of `ToolExecutionStarted`: the
        // waiter cannot reach the tool-start frontier until this returns.
        //
        // A failed commit must not grant authority the durable record does not
        // support. The interaction stays durably open, which is the honest
        // record: a prompt existed and its settlement never committed. The
        // waiter receives an internal audit failure, never a product-level
        // provider-absence result.
        let event = settled_envelope(
            pending.source.request(),
            audit_settlement(&outcome),
            Utc::now(),
        );
        let settled_audit = match &pending.wait {
            Some((wait, approval)) => {
                wait.store
                    .commit_native_interaction(&wait.owner, approval.clone(), event)
            }
            None => self.audit.commit_interaction_settled(event),
        }
        .ok();
        let settled = settled_audit.is_some();
        let observer = self
            .observer
            .lock()
            .expect("interaction observer poisoned")
            .clone();
        let route = self
            .route
            .lock()
            .expect("interaction route poisoned")
            .clone();
        let route_event = settled
            .then(|| {
                route.as_ref().map(|_| InteractionRouteEvent::Settled {
                    interaction: pending.source.request().interaction_ref(),
                    outcome: outcome.clone(),
                })
            })
            .flatten();
        let cancellation = pending.cancellation.clone();
        let payload = WaiterPayload {
            outcome: outcome.clone(),
            waiter_admission: Some(pending.admission),
            settlement: Some(SettlementNotification {
                admission: Some(settlement_admission),
                observer,
                interaction_id: interaction_id.clone(),
                outcome,
                audit: settled_audit,
                proof: state.head_proof(),
            }),
        };
        drop(state);
        Ok(SettlementDelivery {
            transition: SettleTransition {
                cancellation_won,
                audit_committed: settled,
            },
            sender: pending.sender,
            payload,
            route,
            route_event,
            cancellation,
        })
    }

    #[cfg(test)]
    fn deliver_sync(&self, delivery: SettlementDelivery) -> Result<(), InteractionFailure> {
        let SettlementDelivery {
            sender,
            payload,
            route,
            route_event,
            cancellation,
            transition,
        } = delivery;
        if !transition.audit_committed {
            cancellation.mark_interaction_failure();
            self.park_after_terminal_transition();
            let _ = sender.send(Err(
                rustx_events::runtime::interaction::InteractionFailure::AuditFailed,
            ));
            return Err(rustx_events::runtime::interaction::InteractionFailure::AuditFailed);
        }
        if let (Some(route), Some(event)) = (route, route_event)
            && let Err(error) = route.try_publish(event)
        {
            cancellation.mark_interaction_failure();
            self.park_after_terminal_transition();
            let failure = rustx_events::runtime::interaction::InteractionFailure::from(error);
            let _ = sender.send(Err(failure));
            return Err(failure);
        }
        self.park_after_terminal_transition();
        let _ = sender.send(Ok(payload));
        Ok(())
    }

    async fn deliver_async(&self, delivery: SettlementDelivery) -> Result<(), InteractionFailure> {
        let SettlementDelivery {
            sender,
            payload,
            route,
            route_event,
            cancellation,
            transition,
        } = delivery;
        if !transition.audit_committed {
            cancellation.mark_interaction_failure();
            #[cfg(test)]
            self.park_after_terminal_transition();
            let _ = sender.send(Err(
                rustx_events::runtime::interaction::InteractionFailure::AuditFailed,
            ));
            return Err(rustx_events::runtime::interaction::InteractionFailure::AuditFailed);
        }
        if let (Some(route), Some(event)) = (route, route_event)
            && let Err(error) = route.publish(event).await
        {
            cancellation.mark_interaction_failure();
            #[cfg(test)]
            self.park_after_terminal_transition();
            let failure = rustx_events::runtime::interaction::InteractionFailure::from(error);
            let _ = sender.send(Err(failure));
            return Err(failure);
        }
        #[cfg(test)]
        self.park_after_terminal_transition();
        let _ = sender.send(Ok(payload));
        Ok(())
    }

    fn abandon_after_control_failure(
        &self,
        interaction_id: &InteractionId,
        cancellation: &ExecutionCancellation,
    ) {
        cancellation.mark_interaction_failure();
        let pending = self
            .state
            .lock()
            .expect("interaction state poisoned")
            .remove_pending(interaction_id);
        let Some(pending) = pending else {
            return;
        };
        let _ = pending.sender.send(Err(
            rustx_events::runtime::interaction::InteractionFailure::ControlLost,
        ));
    }

    fn notify_pending(
        &self,
        source: &Arc<PendingInteractionSource>,
        audit: Option<&(RuntimeEventEnvelope, TranscriptCursor)>,
        proof: &PendingHeadProof,
    ) {
        if let Some(observer) = self
            .observer
            .lock()
            .expect("interaction observer poisoned")
            .as_ref()
        {
            observer.on_pending(source, audit, proof);
        }
        #[cfg(test)]
        self.pending_published.notify_one();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SettleTransition {
    cancellation_won: bool,
    audit_committed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InteractionError {
    NotPending { interaction_id: InteractionId },
    InvalidResponse { message: String },
    AuditFailed { interaction_id: InteractionId },
    ControlLost { interaction_id: InteractionId },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum RoutedInteractionError {
    NotPending { interaction: InteractionRef },
    InvalidResponse { message: String },
    AuditFailed { interaction: InteractionRef },
}

pub(crate) fn route_error(
    interaction: &InteractionRef,
    error: InteractionError,
) -> RoutedInteractionError {
    match error {
        InteractionError::NotPending { .. } | InteractionError::ControlLost { .. } => {
            RoutedInteractionError::NotPending {
                interaction: interaction.clone(),
            }
        }
        InteractionError::InvalidResponse { message } => {
            RoutedInteractionError::InvalidResponse { message }
        }
        InteractionError::AuditFailed { .. } => RoutedInteractionError::AuditFailed {
            interaction: interaction.clone(),
        },
    }
}

impl core::fmt::Display for InteractionError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NotPending { interaction_id } => {
                write!(f, "interaction {interaction_id} is not pending")
            }
            Self::InvalidResponse { message } => f.write_str(message),
            Self::AuditFailed { interaction_id } => write!(
                f,
                "interaction {interaction_id} could not commit its durable settlement"
            ),
            Self::ControlLost { interaction_id } => write!(
                f,
                "the reliable route for interaction {interaction_id} was lost"
            ),
        }
    }
}

impl std::error::Error for InteractionError {}

fn validate_response_for(
    subject: &InteractionSubject,
    response: &InteractionResponse,
) -> Result<InteractionResponse, InteractionError> {
    match (subject, response) {
        (
            InteractionSubject::Review { review },
            rustx_events::runtime::interaction::InteractionResponse::Review { response: decision },
        ) => {
            review
                .validate_response(decision)
                .map_err(|message| InteractionError::InvalidResponse { message })?;
            Ok(response.clone())
        }
        (
            InteractionSubject::Questionnaire { questionnaire, .. },
            rustx_events::runtime::interaction::InteractionResponse::Questionnaire { response },
        ) => normalize_questionnaire_response(questionnaire, response)
            .and_then(|response| {
                let settlement = match &response {
                    QuestionnaireResponse::Submitted(submission) => {
                        InteractionSettlement::QuestionnaireSubmitted {
                            submission: submission.clone(),
                        }
                    }
                    QuestionnaireResponse::Declined => InteractionSettlement::QuestionnaireDeclined,
                };
                validate_interaction_settlement(subject, &settlement)?;
                Ok(
                    rustx_events::runtime::interaction::InteractionResponse::Questionnaire {
                        response,
                    },
                )
            })
            .map_err(|message| InteractionError::InvalidResponse { message }),
        (
            InteractionSubject::Approval { .. },
            rustx_events::runtime::interaction::InteractionResponse::Approval { .. },
        ) => {
            let rustx_events::runtime::interaction::InteractionResponse::Approval { decision } =
                response
            else {
                unreachable!("the tuple pattern already matched Approval")
            };
            let settlement = match decision {
                rustx_events::runtime::interaction::ApprovalDecision::Allow => {
                    InteractionSettlement::Approved
                }
                rustx_events::runtime::interaction::ApprovalDecision::Deny { reason } => {
                    InteractionSettlement::Denied {
                        reason: reason.clone(),
                    }
                }
            };
            validate_interaction_settlement(subject, &settlement)
                .map_err(|message| InteractionError::InvalidResponse { message })?;
            Ok(response.clone())
        }
        _ => Err(InteractionError::InvalidResponse {
            message: "interaction response kind does not match its request".to_owned(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustx_host::cancellation::AgentCancellation;

    use crate::runtime::identity::ConversationId;
    use rustx_events::interaction::{MAX_APPROVAL_REQUEST_REASON_CHARS, MAX_QUESTION_TEXT_CHARS};
    use rustx_transcript::runtime::types::ConversationLifecycleState;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::oneshot;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[allow(clippy::too_many_lines)]
    async fn durable_interaction_request_is_readable_before_owner_publication() {
        use crate::runtime::observation::{ConversationObservation, PendingObservations};
        use rustx_session::Session;
        struct ReleaseCommit(Arc<crate::tools::background::test_sync::CommitBoundaryHook>);
        impl Drop for ReleaseCommit {
            fn drop(&mut self) {
                self.0.proceed();
            }
        }
        struct Audit {
            store: Arc<Session>,
            gate: Arc<crate::tools::background::test_sync::CommitBoundaryHook>,
        }
        impl ConversationInteractionAudit for Audit {
            fn conversation_id(&self) -> &ConversationId {
                rustx_session::SessionReader::conversation_id(self.store.as_ref())
            }
            fn commit_interaction_requested(
                &self,
                event: RuntimeEventEnvelope,
            ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), rustx_session::StoreError>
            {
                let result = self.store.commit_interaction_requested(event)?;
                self.gate.enter(); // Real SQLite commit, before pending-map installation.
                Ok(result)
            }
            fn commit_interaction_settled(
                &self,
                event: RuntimeEventEnvelope,
            ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), rustx_session::StoreError>
            {
                self.store.commit_interaction_settled(event)
            }
        }
        struct Observer {
            fanout: crate::runtime::observation::ObservationFanout,
        }
        impl Observer {
            fn publish(&self, sequence: u64, observation: ConversationObservation) {
                let observation = ConversationObservation::Published {
                    journal_sequence: sequence,
                    observation: Box::new(observation),
                };
                self.fanout.push(&observation);
            }
        }
        impl InteractionObserver for Observer {
            fn on_pending(
                &self,
                source: &Arc<PendingInteractionSource>,
                event: Option<&(RuntimeEventEnvelope, TranscriptCursor)>,
                _proof: &PendingHeadProof,
            ) {
                let (event, cursor) = event.expect("fresh request");
                self.publish(
                    event.sequence,
                    ConversationObservation::InteractionPending {
                        interaction: source.header().clone(),
                        audit: Some((event.clone(), *cursor)),
                    },
                );
            }
            fn on_settled(
                &self,
                id: &InteractionId,
                _outcome: &InteractionOutcome,
                audit: Option<&(RuntimeEventEnvelope, TranscriptCursor)>,
                _proof: &PendingHeadProof,
            ) {
                let (event, _) = audit.expect("the actual durable settlement receipt");
                self.publish(
                    event.sequence,
                    ConversationObservation::InteractionSettled {
                        interaction: rustx_events::runtime::interaction::InteractionRef::new(
                            ConversationId::new("conv_d4414864-5f68-7e4e-8937-dfb61ccc4692"),
                            id.clone(),
                        ),
                        audit: audit.cloned(),
                    },
                );
            }
        }
        let id = ConversationId::new("conv_d4414864-5f68-7e4e-8937-dfb61ccc4692");
        let store = Arc::new(Session::in_memory(id.clone()).unwrap());
        let queue = Arc::new(PendingObservations::new());
        let source: Arc<rustx_session::Session> = store.clone();
        let initial_journal = store.observe_journal(queue.clone()).unwrap();
        assert_eq!(initial_journal, 0);
        queue.bind_journal(&source, initial_journal);
        let gate = Arc::new(crate::tools::background::test_sync::CommitBoundaryHook::default());
        let lifecycle = ConversationLifecycle::new();
        assert!(lifecycle.activate());
        let coordinator = Arc::new(InteractionCoordinator::new(
            id.clone(),
            lifecycle,
            Arc::new(Audit {
                store: store.clone(),
                gate: gate.clone(),
            }),
        ));
        coordinator.install_observer(Arc::new(Observer {
            fanout: crate::runtime::observation::ObservationFanout::new(queue.clone()),
        }));
        coordinator.set_provider_available(true);
        let mut projection = crate::session_view::projection::LiveProjection::new(
            id,
            vec![],
            crate::observation::capability_source::CapabilityView {
                revision: crate::runtime::identity::CapabilityRevision::new(1),
                tools: vec![],
                available_tools: vec![],
                skills: vec![],
                sources: vec![],
            },
            None,
        );
        let before_source_cut = store.observation_read_cut().unwrap();
        let _release_commit = ReleaseCommit(gate.clone());
        let (_, before_cursor, before_through) = projection.snapshot_cut().unwrap();
        let publisher = coordinator.clone();
        let task = tokio::task::spawn_blocking(move || {
            publish_questionnaire(&publisher, "interaction-attempt").unwrap()
        });
        gate.wait_entered();
        let committed_cut = store.observation_read_cut().unwrap();
        assert_eq!(
            committed_cut.read.journal,
            before_source_cut.read.journal + 1
        );
        let committed = queue.drain();
        assert!(committed.iter().flat_map(ConversationObservation::facts).any(|fact|
            matches!(fact, ConversationObservation::JournalFact(witness) if witness.sequence == committed_cut.read.journal)
        ));
        let (before, cursor, through) = projection.snapshot_cut().unwrap();
        assert_eq!(cursor, before_cursor);
        assert_eq!(through, before_through);
        assert_eq!(
            before.pending_interactions,
            [] as [crate::observation::interaction::ViewInteractionHeader; 0]
        );
        assert_eq!(
            crate::session_view::trace::TraceProjection::at_cut(store.as_ref(), &before_source_cut)
                .unwrap()
                .page(None, 32)
                .unwrap()
                .records,
            [] as [crate::observation::trace::types::TraceRecord; 0]
        );
        gate.proceed();
        let ticket = task.await.unwrap();
        for observation in committed.into_iter().chain(queue.drain()) {
            projection.apply(observation);
        }
        let (after, cursor, through) = projection.snapshot_cut().unwrap();
        assert!(cursor > before_cursor);
        assert_eq!(after.pending_interactions[0].request_id, ticket.id);
        let published_source_cut = store.observation_read_cut().unwrap();
        assert_eq!(published_source_cut.read.journal, through);
        let trace = crate::session_view::trace::TraceProjection::at_cut(
            store.as_ref(),
            &published_source_cut,
        )
        .unwrap()
        .page(None, 32)
        .unwrap();
        assert_eq!(trace.records.len(), 1);
        assert_eq!(
            trace.records[0].native_id.as_deref(),
            Some(ticket.id.as_str())
        );
        coordinator
            .respond(
                &ticket.id,
                rustx_events::runtime::interaction::InteractionResponse::Questionnaire {
                    response: QuestionnaireResponse::Declined,
                },
            )
            .unwrap();
        let cancellation =
            AgentCancellation::new(CancellationReason::UserRequested).execution_cancellation();
        coordinator.wait(ticket, cancellation).await;
        for observation in queue.drain() {
            projection.apply(observation);
        }
        assert_eq!(
            projection.snapshot().unwrap().0.pending_interactions,
            [] as [crate::observation::interaction::ViewInteractionHeader; 0]
        );
    }

    #[test]
    fn t14_t18_pending_source_errors_distinguish_invalid_range_expiry_and_unavailability() {
        use crate::runtime::identity::{ObservationCollectionCut, ObservationCollectionReadError};
        let (owner, _audit) = audited_coordinator();
        let cut = owner.observation_head().cut;
        assert!(matches!(
            owner.observation_page(cut, None, 0),
            Err(ObservationCollectionReadError::InvalidRequest(_))
        ));
        let absent = rustx_events::runtime::interaction::InteractionRef::new(
            owner.conversation_id.clone(),
            InteractionId::new("absent"),
        );
        assert!(owner.observation_source(&absent).is_none());
        assert!(matches!(
            owner.observation_page(
                ObservationCollectionCut {
                    generation: cut.generation + 1,
                    ..cut
                },
                None,
                1
            ),
            Err(ObservationCollectionReadError::CutExpired)
        ));
        owner.state.lock().unwrap().observation_generation = u64::MAX;
        assert!(matches!(
            owner.observation_page(owner.observation_head().cut, None, 1),
            Err(ObservationCollectionReadError::Unavailable(_))
        ));
    }

    #[test]
    fn t15_t20_pending_native_head_pages_seek_sparse_sequences_and_fence_mutations() {
        let (owner, _audit) = audited_coordinator();
        owner.set_provider_available(true);
        let tickets = (0..73)
            .map(|index| publish(&owner, "head-page-attempt", &format!("head-{index}")).unwrap())
            .collect::<Vec<_>>();
        let first = owner.observation_head();
        assert_eq!(first.cut.total, 73);
        assert_eq!(first.head.len(), 32);
        assert_eq!(first.next_sequence, Some(32));
        let second = owner
            .observation_page(first.cut, Some(first.head.last().unwrap().0), 32)
            .unwrap();
        assert_eq!(second.head.first().unwrap().0, 32);
        assert_eq!(second.next_sequence, Some(64));
        let third = owner
            .observation_page(first.cut, Some(second.head.last().unwrap().0), 32)
            .unwrap();
        assert_eq!(third.head.len(), 9);
        assert_eq!(third.next_sequence, None);
        let reference = rustx_events::runtime::interaction::InteractionRef::new(
            owner.conversation_id.clone(),
            tickets[70].id.clone(),
        );
        let selected = owner.observation_source(&reference).unwrap();
        assert_eq!(selected.id(), &tickets[70].id);
        owner
            .cancel(&tickets[0].id, CancellationReason::UserRequested)
            .unwrap();
        assert!(owner.observation_page(first.cut, None, 32).is_err());
        let changed = owner.observation_head();
        assert_eq!(changed.cut.total, 72);
        assert_eq!(changed.head.len(), 32);
        assert_eq!(changed.head.first().unwrap().0, 1);
        assert_eq!(changed.head.last().unwrap().0, 32);
        assert!(Arc::ptr_eq(
            &selected,
            &owner.observation_source(&reference).unwrap()
        ));
        owner
            .cancel(&tickets[70].id, CancellationReason::UserRequested)
            .unwrap();
        assert!(owner.observation_source(&reference).is_none());
        drop(tickets);
    }

    fn facts(call: &str) -> ApprovalFacts {
        ApprovalFacts {
            invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new(call),
            },
            tool_id: ToolId::new("tool.read"),
            tool_name: "read".to_owned(),
            origin: ToolOrigin::Builtin,
            mode: ToolInvocationMode::Foreground,
            approval_mode:
                rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::Plan,
            cwd: None,
            arguments: serde_json::json!({"path":"a"}),
            audit_arguments: serde_json::json!({"path":"a"}),
            reason: "native test policy".to_owned(),
        }
    }

    fn publish(
        coordinator: &InteractionCoordinator,
        attempt: &str,
        call: &str,
    ) -> Result<InteractionTicket, InteractionFailure> {
        coordinator.publish_approval(AttemptId::new(attempt), facts(call))
    }

    fn option(label: &str, description: &str) -> OptionSpecification {
        OptionSpecification {
            label: label.to_owned(),
            description: description.to_owned(),
            preview: None,
        }
    }

    fn ask_user_requester() -> InteractionRequester {
        InteractionRequester {
            tool_id: ToolId::new("tool-ask-user"),
            tool_name: "ask_user_question".to_owned(),
            origin: ToolOrigin::Builtin,
        }
    }

    fn questionnaire_specification() -> QuestionnaireSpecification {
        QuestionnaireSpecification {
            questions: vec![QuestionSpecification {
                id: None,
                question: "Choose a deployment target".to_owned(),
                header: "Target".to_owned(),
                answer: AnswerSpecification::SingleChoice(SingleChoiceSpecification {
                    external_url: None,
                    options: vec![
                        option("staging", "A safe test environment."),
                        option("production", "The live environment."),
                    ],
                    allow_custom: true,
                }),
            }],
        }
    }

    fn questionnaire_facts() -> QuestionnaireFacts {
        QuestionnaireFacts {
            invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                call_id: crate::runtime::identity::ToolCallId::new("questionnaire-call"),
            },
            requester: ask_user_requester(),
            questionnaire: questionnaire_specification(),
        }
    }

    fn multi_questionnaire_facts() -> QuestionnaireFacts {
        QuestionnaireFacts {
            invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                call_id: crate::runtime::identity::ToolCallId::new("questionnaire-call"),
            },
            requester: ask_user_requester(),
            questionnaire: QuestionnaireSpecification {
                questions: vec![QuestionSpecification {
                    id: None,
                    question: "Which review surfaces should be enabled?".to_owned(),
                    header: "Surfaces".to_owned(),
                    answer: AnswerSpecification::MultiChoice(MultiChoiceSpecification {
                        options: vec![
                            option("Charts", "Show quantitative charts."),
                            option("Comments", "Show reviewer comments."),
                        ],
                        min_selected: 1,
                        max_selected: 2,
                        allow_custom: true,
                    }),
                }],
            },
        }
    }

    fn single_response(option_index: usize) -> InteractionResponse {
        rustx_events::runtime::interaction::InteractionResponse::Questionnaire {
            response: QuestionnaireResponse::Submitted(QuestionnaireSubmission {
                answers: vec![QuestionnaireAnswerEntry {
                    question_index: 0,
                    answer: QuestionnaireAnswer::Option(OptionAnswer { option_index }),
                }],
            }),
        }
    }

    fn selected(option_indices: Vec<usize>) -> QuestionnaireAnswer {
        QuestionnaireAnswer::Options(OptionsAnswer { option_indices })
    }

    fn publish_questionnaire(
        coordinator: &InteractionCoordinator,
        attempt: &str,
    ) -> Result<InteractionTicket, InteractionFailure> {
        let cancellation =
            AgentCancellation::new(CancellationReason::UserRequested).execution_cancellation();
        coordinator.publish_questionnaire_with_cancellation(
            AttemptId::new(attempt),
            questionnaire_facts(),
            &cancellation,
        )
    }

    #[derive(Default)]
    struct RecordingObserver {
        pending: Mutex<Vec<InteractionRequest>>,
        settled: Mutex<Vec<(InteractionId, InteractionOutcome)>>,
    }

    impl InteractionObserver for RecordingObserver {
        fn on_pending(
            &self,
            source: &Arc<PendingInteractionSource>,
            _audit: Option<&(RuntimeEventEnvelope, TranscriptCursor)>,
            _proof: &PendingHeadProof,
        ) {
            let request = source.request();
            self.pending.lock().unwrap().push(request.clone());
        }

        fn on_settled(
            &self,
            id: &InteractionId,
            outcome: &InteractionOutcome,
            _audit: Option<&(RuntimeEventEnvelope, TranscriptCursor)>,
            _proof: &PendingHeadProof,
        ) {
            self.settled
                .lock()
                .unwrap()
                .push((id.clone(), outcome.clone()));
        }
    }

    #[derive(Clone)]
    struct RecordingRoute {
        events: tokio::sync::mpsc::UnboundedSender<InteractionRouteEvent>,
    }

    impl InteractionRoute for RecordingRoute {
        fn admit_publication(
            &self,
            interaction: InteractionRef,
        ) -> BoxFuture<'static, Result<InteractionPublicationPermit, InteractionAdmissionError>>
        {
            Box::pin(std::future::ready(Ok(
                InteractionPublicationPermit::for_interaction(interaction),
            )))
        }

        fn publish(
            &self,
            event: InteractionRouteEvent,
        ) -> BoxFuture<'static, Result<(), InteractionRouteError>> {
            let events = self.events.clone();
            Box::pin(async move {
                events.send(event).map_err(|_| {
                    rustx_events::runtime::interaction::InteractionRouteError::ControlLost
                })
            })
        }

        fn try_publish(&self, event: InteractionRouteEvent) -> Result<(), InteractionRouteError> {
            self.events
                .send(event)
                .map_err(|_| rustx_events::runtime::interaction::InteractionRouteError::ControlLost)
        }

        fn try_admit_publication(
            &self,
            interaction: InteractionRef,
        ) -> Result<InteractionPublicationPermit, InteractionAdmissionError> {
            Ok(InteractionPublicationPermit::for_interaction(interaction))
        }
    }

    struct RequestedRouteFailure {
        admitted: Mutex<Option<oneshot::Sender<InteractionRef>>>,
        release: Arc<tokio::sync::Notify>,
    }

    impl InteractionRoute for RequestedRouteFailure {
        fn admit_publication(
            &self,
            interaction: InteractionRef,
        ) -> BoxFuture<'static, Result<InteractionPublicationPermit, InteractionAdmissionError>>
        {
            let admitted = self
                .admitted
                .lock()
                .expect("requested-route admission lock")
                .take();
            let release = self.release.clone();
            let permit = InteractionPublicationPermit::for_interaction(interaction.clone());
            Box::pin(async move {
                if let Some(sender) = admitted {
                    let _ = sender.send(interaction);
                }
                release.notified().await;
                Ok(permit)
            })
        }

        fn publish(
            &self,
            _event: InteractionRouteEvent,
        ) -> BoxFuture<'static, Result<(), InteractionRouteError>> {
            Box::pin(std::future::ready(Err(
                rustx_events::runtime::interaction::InteractionRouteError::ControlLost,
            )))
        }

        fn try_publish(&self, _event: InteractionRouteEvent) -> Result<(), InteractionRouteError> {
            Err(rustx_events::runtime::interaction::InteractionRouteError::ControlLost)
        }

        fn try_admit_publication(
            &self,
            interaction: InteractionRef,
        ) -> Result<InteractionPublicationPermit, InteractionAdmissionError> {
            Ok(InteractionPublicationPermit::for_interaction(interaction))
        }
    }

    struct SettledRouteFailure {
        events: tokio::sync::mpsc::UnboundedSender<InteractionRouteEvent>,
        fail_settlement: Arc<AtomicBool>,
    }

    impl InteractionRoute for SettledRouteFailure {
        fn admit_publication(
            &self,
            interaction: InteractionRef,
        ) -> BoxFuture<'static, Result<InteractionPublicationPermit, InteractionAdmissionError>>
        {
            Box::pin(std::future::ready(Ok(
                InteractionPublicationPermit::for_interaction(interaction),
            )))
        }

        fn publish(
            &self,
            event: InteractionRouteEvent,
        ) -> BoxFuture<'static, Result<(), InteractionRouteError>> {
            let events = self.events.clone();
            let fail_settlement = self.fail_settlement.load(Ordering::SeqCst);
            Box::pin(async move {
                if fail_settlement && matches!(event, InteractionRouteEvent::Settled { .. }) {
                    return Err(
                        rustx_events::runtime::interaction::InteractionRouteError::ControlLost,
                    );
                }
                events.send(event).map_err(|_| {
                    rustx_events::runtime::interaction::InteractionRouteError::ControlLost
                })
            })
        }

        fn try_publish(&self, event: InteractionRouteEvent) -> Result<(), InteractionRouteError> {
            if self.fail_settlement.load(Ordering::SeqCst)
                && matches!(event, InteractionRouteEvent::Settled { .. })
            {
                return Err(rustx_events::runtime::interaction::InteractionRouteError::ControlLost);
            }
            self.events
                .send(event)
                .map_err(|_| rustx_events::runtime::interaction::InteractionRouteError::ControlLost)
        }

        fn try_admit_publication(
            &self,
            interaction: InteractionRef,
        ) -> Result<InteractionPublicationPermit, InteractionAdmissionError> {
            Ok(InteractionPublicationPermit::for_interaction(interaction))
        }
    }

    struct PendingIdObserver {
        sender: Mutex<Option<oneshot::Sender<InteractionId>>>,
    }

    impl InteractionObserver for PendingIdObserver {
        fn on_pending(
            &self,
            source: &Arc<PendingInteractionSource>,
            _audit: Option<&(RuntimeEventEnvelope, TranscriptCursor)>,
            _proof: &PendingHeadProof,
        ) {
            let request = source.request();
            if let Some(sender) = self.sender.lock().unwrap().take() {
                let _ = sender.send(request.id.clone());
            }
        }

        fn on_settled(
            &self,
            _id: &InteractionId,
            _outcome: &InteractionOutcome,
            _audit: Option<&(RuntimeEventEnvelope, TranscriptCursor)>,
            _proof: &PendingHeadProof,
        ) {
        }
    }

    fn coordinator() -> Arc<InteractionCoordinator> {
        audited_coordinator().0
    }

    fn audited_coordinator() -> (Arc<InteractionCoordinator>, Arc<RecordingInteractionAudit>) {
        let lifecycle = ConversationLifecycle::new();
        assert!(lifecycle.activate());
        let conversation_id = ConversationId::new("conv_8b34dbc2-c05e-74d7-825d-48efeace8245");
        let audit = RecordingInteractionAudit::new(conversation_id.clone());
        let coordinator = Arc::new(InteractionCoordinator::new(
            conversation_id,
            lifecycle,
            audit.clone(),
        ));
        (coordinator, audit)
    }

    #[tokio::test]
    async fn review_for_a_foreign_conversation_cannot_publish() {
        let (owner, audit) = audited_coordinator();
        owner.set_provider_available(true);
        let mut instance = rustx_transcript::runtime::workflow::test_instance("review", "human");
        instance.block.run.conversation_id =
            ConversationId::new("conv_0f3f0cba-1d5b-7e19-8c43-5c7a7d4e9a10");
        let review =
            rustx_events::review::ReviewSpecification::new(instance, "P".into(), ["Approve"]);
        let cancellation =
            rustx_host::cancellation::AgentCancellation::new(CancellationReason::UserRequested);
        assert!(matches!(
            owner
                .request_review(
                    review.clone(),
                    rustx_events::runtime::interaction::InteractionExecution::Attempt {
                        attempt_id: review
                            .instance
                            .block
                            .run
                            .origin
                            .attempt_id()
                            .unwrap()
                            .clone(),
                        turn: 1
                    },
                    cancellation.execution_cancellation()
                )
                .await,
            Err(rustx_events::runtime::interaction::InteractionFailure::Invalid)
        ));
        assert_eq!(owner.pending_count(), 0);
        assert_eq!(audit.events(), [] as [rustx_events::types::RuntimeEvent; 0]);
    }

    #[tokio::test]
    async fn review_requested_and_accepted_history_never_recreate_a_waiter() {
        for accepted in [false, true] {
            let (first, audit) = audited_coordinator();
            first.set_provider_available(true);
            let mut instance =
                rustx_transcript::runtime::workflow::test_instance("review", "human");
            instance.block.run.conversation_id =
                ConversationId::new("conv_8b34dbc2-c05e-74d7-825d-48efeace8245");
            let review =
                rustx_events::review::ReviewSpecification::new(instance, "A".into(), ["Approve"]);
            let response = rustx_events::runtime::interaction::InteractionResponse::Review {
                response: review.choose(0),
            };
            let cancellation =
                rustx_host::cancellation::AgentCancellation::new(CancellationReason::UserRequested);
            let mut wait = Box::pin(
                first.request_review(
                    review.clone(),
                    rustx_events::runtime::interaction::InteractionExecution::Attempt {
                        attempt_id: review
                            .instance
                            .block
                            .run
                            .origin
                            .attempt_id()
                            .unwrap()
                            .clone(),
                        turn: 1,
                    },
                    cancellation.execution_cancellation(),
                ),
            );
            assert!(futures_util::poll!(&mut wait).is_pending());
            let id = first.pending_snapshot()[0].id.clone();
            if accepted {
                first.respond_async(&id, response.clone()).await.unwrap();
                assert!(futures_util::poll!(&mut wait).is_ready());
            }
            drop(wait);
            drop(first);
            let lifecycle = ConversationLifecycle::new();
            assert!(lifecycle.activate());
            let restarted = InteractionCoordinator::new(
                ConversationId::new("conv_8b34dbc2-c05e-74d7-825d-48efeace8245"),
                lifecycle,
                audit.clone(),
            );
            assert_eq!(
                restarted.pending_snapshot(),
                [] as [rustx_events::runtime::interaction::InteractionRequest; 0]
            );
            assert!(restarted.respond_async(&id, response).await.is_err());
            assert_eq!(audit.events().len(), if accepted { 2 } else { 1 });
        }
    }

    #[test]
    fn identity_is_attempt_owned_and_non_reused_across_attempts() {
        let coordinator = coordinator();
        coordinator.set_provider_available(true);
        let observer = Arc::new(RecordingObserver::default());
        coordinator.install_observer(observer.clone());
        let first = publish(&coordinator, "conversation-attempt-1", "c1");
        let first = first.expect("provider is available");
        let second = publish(&coordinator, "conversation-attempt-1", "c2");
        let second = second.expect("provider is available");
        let restarted = publish(&coordinator, "conversation-attempt-2", "c3");
        let restarted = restarted.expect("provider is available");
        assert_ne!(first.id, second.id);
        assert_ne!(first.id, restarted.id);
        assert_ne!(second.id, restarted.id);
        assert_eq!(coordinator.pending_snapshot().len(), 3);
        assert_eq!(observer.pending.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn ancestor_deadline_during_approval_keeps_typed_audit_provenance() {
        use rustx_transcript::tools::deadline::{ToolCancellationCause, ToolDeadlineKind};
        let (coordinator, audit) = audited_coordinator();
        coordinator.set_provider_available(true);
        let owner = AgentCancellation::new(CancellationReason::UserRequested);
        let (trigger, cancellation) = owner.execution_cancellation().child_execution();
        let ticket = coordinator
            .publish_approval_with_cancellation(
                AttemptId::new("conversation-attempt-1"),
                facts("c1"),
                &cancellation,
            )
            .unwrap();
        let id = ticket.id.clone();
        // Publication has committed the immutable subject. Publish the deadline
        // cause and signal before a late Allow attempts the pending-map frontier.
        trigger.cancel(ToolCancellationCause::Deadline(ToolDeadlineKind::Hard));
        let _ = coordinator.respond(
            &id,
            rustx_events::runtime::interaction::InteractionResponse::Approval {
                decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
            },
        );
        assert_eq!(
            coordinator.wait(ticket, cancellation).await,
            rustx_events::runtime::interaction::InteractionOutcome::DeadlineExpired {
                kind: ToolDeadlineKind::Hard
            }
        );
        assert!(matches!(
            audit.events().last(),
            Some(RuntimeEvent::InteractionSettled {
                settlement: InteractionSettlement::DeadlineExpired {
                    kind: ToolDeadlineKind::Hard
                },
                ..
            })
        ));
        assert!(!owner.is_cancelled());
        assert_eq!(coordinator.pending_count(), 0);
    }

    #[test]
    fn request_identity_is_injected_by_the_conversation_owner() {
        let coordinator = coordinator();
        coordinator.set_provider_available(true);

        let ticket = coordinator
            .publish_approval(AttemptId::new("attempt-owned"), facts("c1"))
            .expect("provider is available");
        let request = coordinator
            .pending_snapshot()
            .into_iter()
            .next()
            .expect("published request");

        assert_eq!(request.id, ticket.id);
        assert_eq!(request.conversation_id, *coordinator.conversation_id());
        assert_eq!(
            request.execution.attempt_id(),
            Some(&AttemptId::new("attempt-owned"))
        );
    }

    #[tokio::test]
    async fn response_wins_and_duplicate_response_is_not_pending() {
        let coordinator = coordinator();
        coordinator.set_provider_available(true);
        let ticket = coordinator
            .publish_approval(AttemptId::new("conversation-attempt-1"), facts("c1"))
            .expect("provider is available");
        let id = ticket.id.clone();
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let wait = coordinator.wait(ticket, cancellation.execution_cancellation());
        let response = rustx_events::runtime::interaction::InteractionResponse::Approval {
            decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
        };
        coordinator
            .respond(&id, response.clone())
            .expect("accepted");
        assert_eq!(
            wait.await,
            rustx_events::runtime::interaction::InteractionOutcome::Responded { response }
        );
        assert_eq!(
            coordinator.respond(
                &id,
                rustx_events::runtime::interaction::InteractionResponse::Approval {
                    decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
                }
            ),
            Err(InteractionError::NotPending { interaction_id: id })
        );
    }

    #[tokio::test]
    async fn stale_allow_cannot_settle_another_call_in_the_same_resumed_attempt() {
        let (first, audit) = audited_coordinator();
        first.set_provider_available(true);
        let execution = InteractionExecution::Attempt {
            attempt_id: AttemptId::new("conversation-attempt-1"),
            turn: 3,
        };
        let owner = AgentCancellation::new(CancellationReason::UserRequested);
        let cancellation = owner.execution_cancellation();
        let ticket = first
            .publish_approval_async(execution.clone(), facts("c1"), &cancellation)
            .await
            .unwrap();
        let stale = ticket.id.clone();
        let allow = rustx_events::runtime::interaction::InteractionResponse::Approval {
            decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
        };
        first.respond_async(&stale, allow.clone()).await.unwrap();
        assert_eq!(
            first.wait(ticket, cancellation.clone()).await,
            InteractionOutcome::Responded {
                response: allow.clone()
            }
        );
        let conversation = first.conversation_id().clone();
        drop(first);

        let lifecycle = ConversationLifecycle::new();
        assert!(lifecycle.activate());
        let reopened = InteractionCoordinator::new(conversation, lifecycle, audit.clone());
        reopened.set_provider_available(true);
        let next = reopened
            .publish_approval_async(execution, facts("c2"), &cancellation)
            .await
            .unwrap();
        assert_eq!(
            reopened.respond_async(&stale, allow.clone()).await,
            Err(InteractionError::NotPending {
                interaction_id: stale.clone()
            })
        );
        assert_ne!(next.id, stale);
        assert_eq!(reopened.pending_count(), 1);
        assert_eq!(reopened.pending_snapshot()[0].id, next.id);
        assert_eq!(audit.events().len(), 3);
        reopened
            .respond_async(&next.id, allow.clone())
            .await
            .unwrap();
        assert_eq!(
            reopened.wait(next, cancellation).await,
            InteractionOutcome::Responded { response: allow }
        );
        assert_eq!(audit.events().len(), 4);
    }

    #[tokio::test]
    async fn executable_questionnaire_reattaches_then_reuses_the_committed_answer() {
        use crate::runtime::identity::{EventId, MessageId};
        use rustx_session::Session;
        use rustx_transcript::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("conversation.sqlite");
        let conversation = coordinator().conversation_id().clone();
        let attempt = AttemptId::new("question-attempt");
        let occurrence = ToolCallOccurrenceRef::new(
            MessageId::new("question-parent"),
            ContentBlockIndex::new(0),
        );
        let open = || Arc::new(Session::open(conversation.clone(), &path).unwrap());
        let request = |coordinator: Arc<InteractionCoordinator>| {
            let facts = questionnaire_facts();
            let wait = NativeWait::direct(
                open(),
                attempt.clone(),
                facts.invocation_id.clone(),
                &occurrence,
            );
            let execution = rustx_events::runtime::interaction::InteractionExecution::Attempt {
                attempt_id: attempt.clone(),
                turn: 1,
            };
            let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
            async move {
                wait.scope(coordinator.request_questionnaire(
                    execution,
                    facts,
                    cancellation.execution_cancellation(),
                ))
                .await
            }
        };
        let original = {
            let store = open();
            store.initialize(&[]).unwrap();
            store
                .append_fixture_event(RuntimeEventEnvelope {
                    event_id: EventId::new("question-attempt-start"),
                    attempt_id: Some(attempt.clone()),
                    turn_id: None,
                    conversation_id: conversation.clone(),
                    tool_occurrence: None,
                    observation: None,
                    sequence: 0,
                    timestamp: Utc::now(),
                    event: RuntimeEvent::AttemptStarted {
                        attempt_id: attempt.clone(),
                    },
                })
                .unwrap();
            drop(store);
            let first = coordinator();
            first.set_provider_available(true);
            let mut waiter = Box::pin(request(first.clone()));
            assert!(futures_util::poll!(&mut waiter).is_pending());
            first.pending_snapshot().pop().unwrap()
        };
        let answer = single_response(0);
        {
            let second = coordinator();
            let mut waiter = Box::pin(request(second.clone()));
            assert!(futures_util::poll!(&mut waiter).is_pending());
            assert_eq!(second.pending_snapshot(), vec![original.clone()]);
            second.respond(&original.id, answer.clone()).unwrap();
            assert!(matches!(
                second.respond(&original.id, answer.clone()),
                Err(InteractionError::NotPending { .. })
            ));
        }
        let third = coordinator();
        assert_eq!(
            request(third.clone()).await.unwrap(),
            rustx_events::runtime::interaction::InteractionOutcome::Responded { response: answer }
        );
        assert_eq!(third.pending_count(), 0);
        assert_eq!(open().read_events(None, 10).unwrap().events.len(), 3);
    }

    #[test]
    fn external_destination_is_live_only() {
        let mut facts = questionnaire_facts();
        let AnswerSpecification::SingleChoice(choice) =
            &mut facts.questionnaire.questions[0].answer
        else {
            panic!("expected a choice");
        };
        let url = "https://example.test/sign-in?state=only-while-pending";
        choice.external_url = Some(url.into());
        facts.questionnaire.questions[0].question = format!("Visit {url}");
        let (request, subject) = facts.into_published(
            ConversationId::new("conv_d4414864-5f68-7e4e-8937-dfb61ccc4692"),
            rustx_events::runtime::interaction::InteractionExecution::Attempt {
                attempt_id: AttemptId::new("attempt"),
                turn: 4,
            },
            InteractionId::new("interaction"),
        );
        let rustx_events::runtime::interaction::InteractionKind::Questionnaire {
            questionnaire,
            ..
        } = request.kind
        else {
            panic!("expected a questionnaire");
        };
        assert!(serde_json::to_string(&questionnaire).unwrap().contains(url));
        assert!(
            !serde_json::to_string(&subject)
                .unwrap()
                .contains("only-while-pending")
        );
        validate_interaction_subject(&subject).unwrap();
    }

    #[tokio::test]
    async fn questionnaire_publishes_once_and_accepts_one_typed_answer() {
        let (coordinator, audit) = audited_coordinator();
        coordinator.set_provider_available(true);
        let expected = questionnaire_facts();
        let owner = AgentCancellation::new(CancellationReason::UserRequested);
        let owner_cancellation = owner.execution_cancellation();
        let ticket = coordinator
            .publish_questionnaire_with_cancellation(
                AttemptId::new("questionnaire-attempt"),
                expected.clone(),
                &owner_cancellation,
            )
            .expect("published");
        let id = ticket.id.clone();
        let request = coordinator
            .pending_snapshot()
            .into_iter()
            .next()
            .expect("one pending questionnaire");
        assert_eq!(request.id, id);
        assert!(matches!(
            request.kind,
            rustx_events::runtime::interaction::InteractionKind::Questionnaire { questionnaire, .. }
                if questionnaire == expected.questionnaire
        ));
        assert!(matches!(
            audit.events().as_slice(),
            [RuntimeEvent::InteractionRequested {
                subject: InteractionSubject::Questionnaire { questionnaire, .. },
                ..
            }] if questionnaire == &expected.questionnaire
        ));
        let waiter = coordinator.wait(ticket, owner.execution_cancellation());
        let response = single_response(0);
        coordinator
            .respond(&id, response.clone())
            .expect("questionnaire submitted");
        assert_eq!(
            waiter.await,
            rustx_events::runtime::interaction::InteractionOutcome::Responded {
                response: response.clone()
            }
        );
        assert_eq!(coordinator.pending_count(), 0);
        assert_eq!(
            coordinator.respond(&id, response),
            Err(InteractionError::NotPending { interaction_id: id })
        );
    }

    #[tokio::test]
    async fn bounded_questionnaire_requester_observes_owner_cancellation_only() {
        let coordinator = coordinator();
        coordinator.set_provider_available(true);
        let (pending_sender, pending_receiver) = oneshot::channel();
        coordinator.install_observer(Arc::new(PendingIdObserver {
            sender: Mutex::new(Some(pending_sender)),
        }));
        let owner = AgentCancellation::new(CancellationReason::UserRequested);
        let requester = QuestionnaireRequester::new(
            coordinator.clone(),
            AttemptId::new("bounded-question-attempt"),
            owner.execution_cancellation(),
            9,
        );
        let waiter =
            tokio::spawn(
                async move { requester.request_questionnaire(questionnaire_facts()).await },
            );
        let interaction_id = pending_receiver.await.expect("Questionnaire was published");
        assert!(owner.request_cancel(CancellationReason::RuntimeShutdown));
        assert_eq!(
            waiter.await.expect("Questionnaire waiter"),
            Ok(
                rustx_events::runtime::interaction::InteractionOutcome::Cancelled {
                    reason: CancellationReason::RuntimeShutdown
                }
            )
        );
        assert_eq!(
            coordinator.respond(&interaction_id, single_response(0),),
            Err(InteractionError::NotPending { interaction_id })
        );
    }

    #[tokio::test]
    async fn questionnaire_rejects_answers_outside_its_declared_vocabulary() {
        let coordinator = coordinator();
        coordinator.set_provider_available(true);
        let ticket =
            publish_questionnaire(&coordinator, "questionnaire-validation").expect("published");
        let id = ticket.id.clone();
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let waiter = coordinator.wait(ticket, cancellation.execution_cancellation());
        assert!(matches!(
            coordinator.respond(
                &id,
                rustx_events::runtime::interaction::InteractionResponse::Questionnaire {
                    response: QuestionnaireResponse::Submitted(QuestionnaireSubmission {
                        answers: vec![QuestionnaireAnswerEntry {
                            question_index: 0,
                            answer: selected(vec![0]),
                        }],
                    }),
                },
            ),
            Err(InteractionError::InvalidResponse { .. })
        ));
        coordinator
            .respond(&id, single_response(1))
            .expect("valid answer");
        assert!(matches!(
            waiter.await,
            rustx_events::runtime::interaction::InteractionOutcome::Responded { .. }
        ));
    }

    #[tokio::test]
    async fn questionnaire_rejects_invalid_indices_labels_duplicates_and_modes() {
        let coordinator = coordinator();
        coordinator.set_provider_available(true);
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let facts = multi_questionnaire_facts();
        let ticket = coordinator
            .publish_questionnaire_with_cancellation(
                AttemptId::new("question-validation-complete"),
                facts,
                &cancellation.execution_cancellation(),
            )
            .expect("published");
        let id = ticket.id.clone();
        let waiter = coordinator.wait(ticket, cancellation.execution_cancellation());

        let invalid_responses = [
            QuestionnaireResponse::Submitted(QuestionnaireSubmission {
                answers: vec![QuestionnaireAnswerEntry {
                    question_index: 1,
                    answer: selected(vec![0]),
                }],
            }),
            QuestionnaireResponse::Submitted(QuestionnaireSubmission {
                answers: vec![
                    QuestionnaireAnswerEntry {
                        question_index: 0,
                        answer: selected(vec![0]),
                    },
                    QuestionnaireAnswerEntry {
                        question_index: 0,
                        answer: selected(vec![1]),
                    },
                ],
            }),
            QuestionnaireResponse::Submitted(QuestionnaireSubmission {
                answers: vec![QuestionnaireAnswerEntry {
                    question_index: 0,
                    answer: selected(vec![7]),
                }],
            }),
            QuestionnaireResponse::Submitted(QuestionnaireSubmission {
                answers: vec![QuestionnaireAnswerEntry {
                    question_index: 0,
                    answer: selected(vec![0, 0]),
                }],
            }),
            QuestionnaireResponse::Submitted(QuestionnaireSubmission {
                answers: vec![QuestionnaireAnswerEntry {
                    question_index: 0,
                    answer: QuestionnaireAnswer::Option(OptionAnswer { option_index: 0 }),
                }],
            }),
        ];
        for response in invalid_responses {
            assert!(matches!(
                coordinator.respond(
                    &id,
                    rustx_events::runtime::interaction::InteractionResponse::Questionnaire {
                        response
                    }
                ),
                Err(InteractionError::InvalidResponse { .. })
            ));
        }

        coordinator
            .respond(
                &id,
                rustx_events::runtime::interaction::InteractionResponse::Questionnaire {
                    response: QuestionnaireResponse::Submitted(QuestionnaireSubmission {
                        answers: vec![QuestionnaireAnswerEntry {
                            question_index: 0,
                            answer: selected(vec![1, 0]),
                        }],
                    }),
                },
            )
            .expect("the valid response wins after rejected responses");
        assert_eq!(
            waiter.await,
            rustx_events::runtime::interaction::InteractionOutcome::Responded {
                response: rustx_events::runtime::interaction::InteractionResponse::Questionnaire {
                    response: QuestionnaireResponse::Submitted(QuestionnaireSubmission {
                        answers: vec![QuestionnaireAnswerEntry {
                            question_index: 0,
                            answer: selected(vec![0, 1]),
                        }],
                    }),
                },
            }
        );
    }

    #[tokio::test]
    async fn explicit_questionnaire_decline_is_a_response_not_attempt_cancellation() {
        let coordinator = coordinator();
        coordinator.set_provider_available(true);
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let ticket = coordinator
            .publish_questionnaire_with_cancellation(
                AttemptId::new("question-decline"),
                questionnaire_facts(),
                &cancellation.execution_cancellation(),
            )
            .expect("published");
        let id = ticket.id.clone();
        let waiter = coordinator.wait(ticket, cancellation.execution_cancellation());
        coordinator
            .respond(
                &id,
                rustx_events::runtime::interaction::InteractionResponse::Questionnaire {
                    response: QuestionnaireResponse::Declined,
                },
            )
            .expect("decline is a valid interaction response");
        assert_eq!(
            waiter.await,
            rustx_events::runtime::interaction::InteractionOutcome::Responded {
                response: rustx_events::runtime::interaction::InteractionResponse::Questionnaire {
                    response: QuestionnaireResponse::Declined,
                },
            }
        );
    }

    #[tokio::test]
    async fn cancellation_racing_question_settles_once_and_late_answer_is_stale() {
        let coordinator = coordinator();
        coordinator.set_provider_available(true);
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let ticket = coordinator
            .publish_questionnaire_with_cancellation(
                AttemptId::new("question-cancel"),
                questionnaire_facts(),
                &cancellation.execution_cancellation(),
            )
            .expect("published");
        let id = ticket.id.clone();
        assert!(cancellation.request_cancel(CancellationReason::RuntimeShutdown));
        assert_eq!(
            coordinator
                .wait(ticket, cancellation.execution_cancellation())
                .await,
            rustx_events::runtime::interaction::InteractionOutcome::Cancelled {
                reason: CancellationReason::RuntimeShutdown
            }
        );
        assert_eq!(
            coordinator.respond(&id, single_response(0),),
            Err(InteractionError::NotPending { interaction_id: id })
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[allow(clippy::too_many_lines)]
    async fn routed_approval_and_questionnaire_keep_one_owner_and_identity() {
        let (coordinator, _audit) = audited_coordinator();
        coordinator.set_provider_available(true);
        let (route_tx, mut route_rx) = tokio::sync::mpsc::unbounded_channel();
        coordinator.install_route(Arc::new(RecordingRoute { events: route_tx }));

        let approval_owner = AgentCancellation::new(CancellationReason::UserRequested);
        let questionnaire_owner = AgentCancellation::new(CancellationReason::UserRequested);
        let approval_task = {
            let coordinator = coordinator.clone();
            let cancellation = approval_owner.execution_cancellation();
            tokio::spawn(async move {
                coordinator
                    .request_approval(
                        rustx_events::runtime::interaction::InteractionExecution::Attempt {
                            attempt_id: AttemptId::new("approval-attempt"),
                            turn: 3,
                        },
                        facts("routed-approval"),
                        cancellation,
                    )
                    .await
            })
        };
        let questionnaire_task = {
            let coordinator = coordinator.clone();
            let cancellation = questionnaire_owner.execution_cancellation();
            tokio::spawn(async move {
                coordinator
                    .request_questionnaire(
                        rustx_events::runtime::interaction::InteractionExecution::Attempt {
                            attempt_id: AttemptId::new("questionnaire-attempt"),
                            turn: 4,
                        },
                        questionnaire_facts(),
                        cancellation,
                    )
                    .await
            })
        };

        let mut requested = Vec::new();
        for _ in 0..2 {
            match route_rx.recv().await.expect("routed request") {
                InteractionRouteEvent::Requested(request) => requested.push(request),
                other @ (InteractionRouteEvent::Settled { .. }
                | InteractionRouteEvent::Removed { .. }) => {
                    panic!("expected requested route event, got {other:?}")
                }
            }
        }
        assert_eq!(requested.len(), 2);
        assert!(requested.iter().any(|request| {
            matches!(
                &request.kind,
                crate::observation::interaction::ViewInteractionKind::Approval
            )
        }));
        assert!(requested.iter().any(|request| {
            matches!(
                &request.kind,
                crate::observation::interaction::ViewInteractionKind::Questionnaire
            )
        }));

        for request in requested.iter().rev() {
            let response = match &request.kind {
                crate::observation::interaction::ViewInteractionKind::Approval => {
                    rustx_events::runtime::interaction::InteractionResponse::Approval {
                        decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
                    }
                }
                crate::observation::interaction::ViewInteractionKind::Questionnaire => {
                    single_response(0)
                }
                crate::observation::interaction::ViewInteractionKind::Review => {
                    panic!("this fixture has no Review")
                }
            };
            coordinator
                .respond_async(&request.request_id, response)
                .await
                .expect("owner accepts its typed response");
        }

        let mut settled = Vec::new();
        for _ in 0..2 {
            match route_rx.recv().await.expect("routed settlement") {
                InteractionRouteEvent::Settled {
                    interaction,
                    outcome,
                } => settled.push((interaction, outcome)),
                other @ (InteractionRouteEvent::Requested(_)
                | InteractionRouteEvent::Removed { .. }) => {
                    panic!("expected settled route event, got {other:?}")
                }
            }
        }
        let requested_refs: std::collections::BTreeSet<_> = requested
            .iter()
            .map(|request| request.interaction.clone())
            .collect();
        let settled_refs: std::collections::BTreeSet<_> = settled
            .iter()
            .map(|(interaction, _)| interaction.clone())
            .collect();
        assert_eq!(settled_refs, requested_refs);
        assert!(settled.iter().any(|(_, outcome)| {
            matches!(
                outcome,
                rustx_events::runtime::interaction::InteractionOutcome::Responded {
                    response: rustx_events::runtime::interaction::InteractionResponse::Approval {
                        decision: rustx_events::runtime::interaction::ApprovalDecision::Allow
                    }
                }
            )
        }));
        assert!(settled.iter().any(|(_, outcome)| {
            matches!(
                outcome,
                rustx_events::runtime::interaction::InteractionOutcome::Responded {
                    response: rustx_events::runtime::interaction::InteractionResponse::Questionnaire { .. }
                }
            )
        }));
        assert!(matches!(
            approval_task.await.expect("approval owner"),
            Ok(
                rustx_events::runtime::interaction::InteractionOutcome::Responded {
                    response: rustx_events::runtime::interaction::InteractionResponse::Approval {
                        decision: rustx_events::runtime::interaction::ApprovalDecision::Allow
                    }
                }
            )
        ));
        assert!(matches!(
            questionnaire_task.await.expect("questionnaire owner"),
            Ok(
                rustx_events::runtime::interaction::InteractionOutcome::Responded {
                    response:
                        rustx_events::runtime::interaction::InteractionResponse::Questionnaire { .. }
                }
            )
        ));
        assert_eq!(coordinator.pending_count(), 0);

        for request in requested {
            assert_eq!(
                coordinator
                    .respond_async(&request.request_id, single_response(0))
                    .await,
                Err(InteractionError::NotPending {
                    interaction_id: request.request_id,
                })
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn requested_route_failure_after_admission_is_control_loss() {
        let (coordinator, audit) = audited_coordinator();
        let (admitted_sender, admitted_receiver) = oneshot::channel();
        let release = Arc::new(tokio::sync::Notify::new());
        coordinator.install_route(Arc::new(RequestedRouteFailure {
            admitted: Mutex::new(Some(admitted_sender)),
            release: release.clone(),
        }));
        let owner = AgentCancellation::new(CancellationReason::UserRequested);
        let request = {
            let coordinator = coordinator.clone();
            let cancellation = owner.execution_cancellation();
            tokio::spawn(async move {
                coordinator
                    .request_approval(
                        rustx_events::runtime::interaction::InteractionExecution::Attempt {
                            attempt_id: AttemptId::new("requested-route-loss"),
                            turn: 3,
                        },
                        facts("requested-route-call"),
                        cancellation,
                    )
                    .await
            })
        };

        let admitted = admitted_receiver.await.expect("admission frontier entered");
        assert_eq!(
            admitted.conversation_id,
            ConversationId::new("conv_8b34dbc2-c05e-74d7-825d-48efeace8245")
        );
        assert_eq!(coordinator.pending_count(), 0);
        assert!(
            audit.events().is_empty(),
            "the requested fact is not committed before the permit returns"
        );

        release.notify_one();
        assert_eq!(
            request.await.expect("request task"),
            Err(rustx_events::runtime::interaction::InteractionFailure::ControlLost)
        );
        assert!(owner.interaction_failed());
        assert_eq!(coordinator.pending_count(), 0);
        assert!(
            audit.events().iter().any(|event| matches!(
                event,
                RuntimeEvent::InteractionRequested { interaction_id, .. }
                    if *interaction_id == admitted.interaction_id
            )),
            "the child committed InteractionRequested before route failure"
        );
        assert!(
            audit
                .events()
                .iter()
                .all(|event| !matches!(event, RuntimeEvent::InteractionSettled { .. })),
            "control loss never fabricates a human settlement"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn settled_route_failure_is_not_silently_ignored() {
        let (coordinator, audit) = audited_coordinator();
        let (route_sender, mut route_receiver) = tokio::sync::mpsc::unbounded_channel();
        let fail_settlement = Arc::new(AtomicBool::new(false));
        coordinator.install_route(Arc::new(SettledRouteFailure {
            events: route_sender,
            fail_settlement: fail_settlement.clone(),
        }));
        let owner = AgentCancellation::new(CancellationReason::UserRequested);
        let request = {
            let coordinator = coordinator.clone();
            let cancellation = owner.execution_cancellation();
            tokio::spawn(async move {
                coordinator
                    .request_approval(
                        rustx_events::runtime::interaction::InteractionExecution::Attempt {
                            attempt_id: AttemptId::new("settled-route-loss"),
                            turn: 3,
                        },
                        facts("settled-route-call"),
                        cancellation,
                    )
                    .await
            })
        };
        let requested = route_receiver.recv().await.expect("requested route event");
        let InteractionRouteEvent::Requested(requested) = requested else {
            panic!("the first route event must be InteractionRequested");
        };
        let interaction_id = requested.request_id.clone();
        fail_settlement.store(true, Ordering::SeqCst);

        assert_eq!(
            coordinator
                .respond_async(
                    &interaction_id,
                    rustx_events::runtime::interaction::InteractionResponse::Approval {
                        decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
                    },
                )
                .await,
            Err(InteractionError::ControlLost {
                interaction_id: interaction_id.clone(),
            })
        );
        assert_eq!(
            request.await.expect("request task"),
            Err(rustx_events::runtime::interaction::InteractionFailure::ControlLost)
        );
        assert!(owner.interaction_failed());
        assert_eq!(coordinator.pending_count(), 0);
        assert!(
            route_receiver.try_recv().is_err(),
            "the failed settled route did not expose a false successful frame"
        );
        assert!(matches!(
            audit.events().as_slice(),
            [
                RuntimeEvent::InteractionRequested { .. },
                RuntimeEvent::InteractionSettled {
                    settlement: InteractionSettlement::Approved,
                    interaction_id: settled_id,
                }
            ] if settled_id == &interaction_id
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn parked_response_transition_beats_cancellation() {
        let coordinator = coordinator();
        coordinator.set_provider_available(true);
        let ticket = coordinator
            .publish_approval(AttemptId::new("conversation-attempt-1"), facts("c1"))
            .expect("provider is available");
        let id = ticket.id.clone();
        let gate = Arc::new(InteractionSettleGate::default());
        gate.arm();
        coordinator.install_settle_gate(Arc::clone(&gate));

        let response = rustx_events::runtime::interaction::InteractionResponse::Approval {
            decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
        };
        let response_coordinator = Arc::clone(&coordinator);
        let response_id = id.clone();
        let response_value = response.clone();
        let response_task =
            tokio::spawn(async move { response_coordinator.respond(&response_id, response_value) });
        gate.wait_entered();

        let (cancel_started, cancel_started_rx) = tokio::sync::oneshot::channel();
        let cancel_coordinator = Arc::clone(&coordinator);
        let cancel_id = id.clone();
        let cancellation_task = tokio::spawn(async move {
            let _ = cancel_started.send(());
            cancel_coordinator.cancel(&cancel_id, CancellationReason::RuntimeShutdown)
        });
        cancel_started_rx
            .await
            .expect("cancellation contender started");

        gate.release();
        response_task
            .await
            .expect("response task")
            .expect("response wins");
        assert_eq!(
            cancellation_task.await.expect("cancellation task"),
            Err(InteractionError::NotPending {
                interaction_id: id.clone()
            })
        );

        let cancellation = AgentCancellation::new(CancellationReason::RuntimeShutdown);
        assert_eq!(
            coordinator
                .wait(ticket, cancellation.execution_cancellation())
                .await,
            rustx_events::runtime::interaction::InteractionOutcome::Responded { response }
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn cancellation_authority_wins_before_waiter_terminal_poll() {
        let coordinator = coordinator();
        coordinator.set_provider_available(true);
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let ticket = coordinator
            .publish_approval_with_cancellation(
                AttemptId::new("conversation-attempt-1"),
                facts("c1"),
                &cancellation.execution_cancellation(),
            )
            .expect("provider is available");
        let id = ticket.id.clone();
        let waiter_gate = Arc::new(InteractionWaitCancellationGate::default());
        waiter_gate.arm();
        coordinator.install_wait_cancellation_gate(waiter_gate.clone());

        let waiter_coordinator = Arc::clone(&coordinator);
        let waiter_cancellation = cancellation.clone();
        let waiter = tokio::spawn(async move {
            waiter_coordinator
                .wait(ticket, waiter_cancellation.execution_cancellation())
                .await
        });

        assert!(cancellation.request_cancel(CancellationReason::UserRequested));
        let waiter_gate_for_wait = waiter_gate.clone();
        tokio::task::spawn_blocking(move || waiter_gate_for_wait.wait_entered())
            .await
            .expect("waiter cancellation gate task");
        assert_eq!(cancellation.reason(), CancellationReason::UserRequested);

        assert_eq!(
            coordinator
                .respond(
                    &id,
                    rustx_events::runtime::interaction::InteractionResponse::Approval {
                        decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
                    },
                )
                .expect_err("the response is stale once cancellation already won"),
            InteractionError::NotPending {
                interaction_id: id.clone()
            }
        );
        assert_eq!(coordinator.pending_count(), 0);

        waiter_gate.release();
        assert_eq!(
            waiter.await.expect("waiter task"),
            rustx_events::runtime::interaction::InteractionOutcome::Cancelled {
                reason: CancellationReason::UserRequested
            }
        );
    }

    #[tokio::test]
    async fn cancellation_wins_and_late_response_cannot_resume() {
        let coordinator = coordinator();
        coordinator.set_provider_available(true);
        let ticket = coordinator
            .publish_approval(AttemptId::new("conversation-attempt-1"), facts("c1"))
            .expect("provider is available");
        let id = ticket.id.clone();
        let cancellation = AgentCancellation::new(CancellationReason::RuntimeShutdown);
        let wait = coordinator.wait(ticket, cancellation.execution_cancellation());
        assert!(cancellation.request_cancel(CancellationReason::RuntimeShutdown));
        assert_eq!(
            wait.await,
            rustx_events::runtime::interaction::InteractionOutcome::Cancelled {
                reason: CancellationReason::RuntimeShutdown
            }
        );
        assert_eq!(
            coordinator.respond(
                &id,
                rustx_events::runtime::interaction::InteractionResponse::Approval {
                    decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
                }
            ),
            Err(InteractionError::NotPending { interaction_id: id })
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn parked_cancellation_transition_rejects_response() {
        let coordinator = coordinator();
        coordinator.set_provider_available(true);
        let ticket = coordinator
            .publish_approval(AttemptId::new("conversation-attempt-1"), facts("c1"))
            .expect("provider is available");
        let id = ticket.id.clone();
        let gate = Arc::new(InteractionSettleGate::default());
        gate.arm();
        coordinator.install_settle_gate(Arc::clone(&gate));

        let cancel_coordinator = Arc::clone(&coordinator);
        let cancel_id = id.clone();
        let cancel_task = tokio::spawn(async move {
            cancel_coordinator.cancel(&cancel_id, CancellationReason::RuntimeShutdown)
        });
        gate.wait_entered();

        let (response_started, response_started_rx) = tokio::sync::oneshot::channel();
        let response_coordinator = Arc::clone(&coordinator);
        let response_id = id.clone();
        let response_task = tokio::spawn(async move {
            let _ = response_started.send(());
            response_coordinator.respond(
                &response_id,
                rustx_events::runtime::interaction::InteractionResponse::Approval {
                    decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
                },
            )
        });
        response_started_rx
            .await
            .expect("response contender started");

        gate.release();
        cancel_task
            .await
            .expect("cancellation task")
            .expect("cancellation wins");
        assert_eq!(
            response_task.await.expect("response task"),
            Err(InteractionError::NotPending {
                interaction_id: id.clone()
            })
        );

        let cancellation = AgentCancellation::new(CancellationReason::RuntimeShutdown);
        assert_eq!(
            coordinator
                .wait(ticket, cancellation.execution_cancellation())
                .await,
            rustx_events::runtime::interaction::InteractionOutcome::Cancelled {
                reason: CancellationReason::RuntimeShutdown
            }
        );
    }

    #[tokio::test]
    async fn drain_waits_for_waiter_settlement_after_pending_map_is_empty() {
        let coordinator = coordinator();
        coordinator.set_provider_available(true);
        let ticket = coordinator
            .publish_approval(AttemptId::new("conversation-attempt-1"), facts("c1"))
            .expect("provider is available");
        let id = ticket.id.clone();
        let lifecycle = coordinator.lifecycle.clone();
        assert!(lifecycle.begin_drain());
        coordinator.cancel_pending(CancellationReason::RuntimeShutdown);
        assert_eq!(coordinator.pending_count(), 0, "the pending map is empty");
        assert_eq!(lifecycle.state(), ConversationLifecycleState::Draining);
        assert!(
            !lifecycle.mark_quiescent(),
            "the waiter payload still owns lifecycle callback authority"
        );

        let cancellation = AgentCancellation::new(CancellationReason::RuntimeShutdown);
        assert_eq!(
            coordinator
                .wait(ticket, cancellation.execution_cancellation())
                .await,
            rustx_events::runtime::interaction::InteractionOutcome::Cancelled {
                reason: CancellationReason::RuntimeShutdown
            }
        );
        assert!(lifecycle.mark_quiescent());
        assert_eq!(lifecycle.state(), ConversationLifecycleState::Quiescent);
        assert_eq!(
            coordinator.respond(
                &id,
                rustx_events::runtime::interaction::InteractionResponse::Approval {
                    decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
                },
            ),
            Err(InteractionError::NotPending { interaction_id: id })
        );
    }

    #[tokio::test]
    async fn settled_observation_follows_waiter_release_before_quiescence() {
        #[derive(Clone)]
        struct StateObserver {
            lifecycle: ConversationLifecycle,
            settled: Arc<Mutex<Vec<ConversationLifecycleState>>>,
        }

        impl InteractionObserver for StateObserver {
            fn on_pending(
                &self,
                source: &Arc<PendingInteractionSource>,
                _audit: Option<&(RuntimeEventEnvelope, TranscriptCursor)>,
                _proof: &PendingHeadProof,
            ) {
                let _request = source.request();
            }

            fn on_settled(
                &self,
                _interaction_id: &InteractionId,
                _outcome: &InteractionOutcome,
                _audit: Option<&(RuntimeEventEnvelope, TranscriptCursor)>,
                _proof: &PendingHeadProof,
            ) {
                self.settled
                    .lock()
                    .expect("settled states lock")
                    .push(self.lifecycle.state());
            }
        }

        let coordinator = coordinator();
        coordinator.set_provider_available(true);
        let lifecycle = coordinator.lifecycle.clone();
        let settled = Arc::new(Mutex::new(Vec::new()));
        coordinator.install_observer(Arc::new(StateObserver {
            lifecycle: lifecycle.clone(),
            settled: settled.clone(),
        }));
        let ticket = coordinator
            .publish_approval(AttemptId::new("conversation-attempt-1"), facts("c1"))
            .expect("provider is available");
        let id = ticket.id.clone();

        assert!(lifecycle.begin_drain());
        coordinator
            .respond(
                &id,
                rustx_events::runtime::interaction::InteractionResponse::Approval {
                    decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
                },
            )
            .expect("response wins");
        assert_eq!(coordinator.pending_count(), 0);
        assert!(settled.lock().expect("settled states lock").is_empty());
        assert!(!lifecycle.mark_quiescent());

        let cancellation = AgentCancellation::new(CancellationReason::RuntimeShutdown);
        assert!(matches!(
            coordinator
                .wait(ticket, cancellation.execution_cancellation())
                .await,
            rustx_events::runtime::interaction::InteractionOutcome::Responded { .. }
        ));
        assert_eq!(
            settled.lock().expect("settled states lock").as_slice(),
            &[ConversationLifecycleState::Draining]
        );
        assert!(lifecycle.mark_quiescent());
    }

    #[test]
    fn lifecycle_admission_and_drain_have_one_total_order() {
        let coordinator = coordinator();
        coordinator.set_provider_available(true);
        let first = coordinator
            .publish_approval(AttemptId::new("conversation-attempt-1"), facts("c1"))
            .expect("admission wins first");
        assert_eq!(coordinator.pending_count(), 1);
        assert!(coordinator.lifecycle.begin_drain());
        coordinator.cancel_pending(CancellationReason::RuntimeShutdown);
        assert_eq!(coordinator.pending_count(), 0);
        drop(first);

        let after_drain =
            coordinator.publish_approval(AttemptId::new("conversation-attempt-1"), facts("c2"));
        assert!(matches!(
            after_drain,
            Err(rustx_events::runtime::interaction::InteractionFailure::PublicationFailed)
        ));
        assert_eq!(coordinator.pending_count(), 0);
    }

    #[test]
    fn delayed_pre_crash_response_cannot_name_post_restart_work() {
        let old = coordinator();
        old.set_provider_available(true);
        let old_ticket = old
            .publish_approval(AttemptId::new("conversation-attempt-1"), facts("old"))
            .expect("old request");
        let old_id = old_ticket.id.clone();
        drop(old_ticket);

        let restarted = coordinator();
        restarted.set_provider_available(true);
        let new_ticket = restarted
            .publish_approval(AttemptId::new("conversation-attempt-2"), facts("new"))
            .expect("new request");
        assert_ne!(old_id, new_ticket.id);
        assert_eq!(
            restarted.respond(
                &old_id,
                rustx_events::runtime::interaction::InteractionResponse::Approval {
                    decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
                },
            ),
            Err(InteractionError::NotPending {
                interaction_id: old_id
            })
        );
        assert_eq!(restarted.pending_count(), 1);
    }

    #[test]
    fn thread_status_counts_logical_waits_beyond_the_observation_head_and_fences_old_cleanup() {
        let owner = coordinator();
        owner.set_provider_available(true);
        let tickets: Vec<_> = (0..40)
            .map(|i| {
                owner
                    .publish_approval(AttemptId::new("old-attempt"), facts(&format!("call-{i}")))
                    .unwrap()
            })
            .collect();
        let question = publish_questionnaire(&owner, "old-attempt").unwrap();
        assert_eq!(
            owner.with_activity_waits(|waits| waits).unwrap(),
            (true, true)
        );
        for (i, ticket) in tickets.iter().enumerate() {
            owner
                .respond(
                    &ticket.id,
                    rustx_events::runtime::interaction::InteractionResponse::Approval {
                        decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
                    },
                )
                .unwrap();
            assert_eq!(
                owner.with_activity_waits(|waits| waits).unwrap(),
                (i != 39, true)
            );
        }
        owner
            .cancel(&question.id, CancellationReason::UserRequested)
            .unwrap();
        assert_eq!(
            owner.with_activity_waits(|waits| waits).unwrap(),
            (false, false)
        );
        let newer = owner
            .publish_approval(AttemptId::new("new-attempt"), facts("new-call"))
            .unwrap();
        drop(tickets);
        drop(question);
        assert!(
            owner
                .respond(
                    &newer.id,
                    rustx_events::runtime::interaction::InteractionResponse::Approval {
                        decision: rustx_events::runtime::interaction::ApprovalDecision::Allow
                    }
                )
                .is_ok()
        );
        assert_eq!(
            owner.with_activity_waits(|waits| waits).unwrap(),
            (false, false)
        );
    }

    #[test]
    fn no_provider_fails_closed_without_creating_pending_work() {
        let (coordinator, audit) = audited_coordinator();
        let outcome =
            coordinator.publish_approval(AttemptId::new("conversation-attempt-1"), facts("c1"));
        assert!(matches!(
            outcome,
            Err(rustx_events::runtime::interaction::InteractionFailure::Unavailable)
        ));
        assert_eq!(coordinator.pending_count(), 0);
        assert!(
            audit.events().is_empty(),
            "a prompt no client could see leaves no audit record"
        );
        assert_eq!(
            coordinator.lifecycle.state(),
            ConversationLifecycleState::Running
        );
    }

    #[test]
    fn requested_audit_commits_before_the_pending_entry_is_observable() {
        struct AuditAtPrompt {
            audit: Arc<RecordingInteractionAudit>,
            seen: Mutex<Vec<RuntimeEvent>>,
        }

        impl InteractionObserver for AuditAtPrompt {
            fn on_pending(
                &self,
                source: &Arc<PendingInteractionSource>,
                _audit: Option<&(RuntimeEventEnvelope, TranscriptCursor)>,
                _proof: &PendingHeadProof,
            ) {
                let _request = source.request();
                *self.seen.lock().unwrap() = self.audit.events();
            }
            fn on_settled(
                &self,
                _id: &InteractionId,
                _outcome: &InteractionOutcome,
                _audit: Option<&(RuntimeEventEnvelope, TranscriptCursor)>,
                _proof: &PendingHeadProof,
            ) {
            }
        }

        let (coordinator, audit) = audited_coordinator();
        coordinator.set_provider_available(true);
        let observer = Arc::new(AuditAtPrompt {
            audit: audit.clone(),
            seen: Mutex::new(Vec::new()),
        });
        coordinator.install_observer(observer.clone());
        let ticket = coordinator
            .publish_approval(AttemptId::new("conversation-attempt-1"), facts("c1"))
            .expect("provider is available");

        let seen = observer.seen.lock().unwrap().clone();
        assert!(
            matches!(
                seen.as_slice(),
                [RuntimeEvent::InteractionRequested { interaction_id, subject: InteractionSubject::Approval { invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent { call_id }, tool_name, .. } }]
                    if *interaction_id == ticket.id
                        && *call_id == ToolCallId::new("c1")
                        && tool_name == "read"
            ),
            "the requested fact must be durable when the prompt is released, saw {seen:?}"
        );

        let envelope = audit.committed().remove(0);
        assert_eq!(
            envelope.event_id,
            interaction_requested_event_id(&ticket.id)
        );
        assert_eq!(
            envelope.attempt_id,
            Some(AttemptId::new("conversation-attempt-1"))
        );
        assert_eq!(envelope.turn_id, Some(TurnId::new("3")));
    }

    #[test]
    fn a_failed_requested_commit_publishes_no_prompt() {
        let (coordinator, audit) = audited_coordinator();
        coordinator.set_provider_available(true);
        let observer = Arc::new(RecordingObserver::default());
        coordinator.install_observer(observer.clone());
        audit.fail_next_requested();

        assert!(matches!(
            coordinator.publish_approval(AttemptId::new("conversation-attempt-1"), facts("c1")),
            Err(rustx_events::runtime::interaction::InteractionFailure::PublicationFailed)
        ));
        assert_eq!(coordinator.pending_count(), 0);
        assert!(observer.pending.lock().unwrap().is_empty());
        assert_eq!(audit.events(), [] as [rustx_events::types::RuntimeEvent; 0]);

        coordinator
            .publish_approval(AttemptId::new("conversation-attempt-1"), facts("c2"))
            .expect("the coordinator still publishes");
        assert_eq!(coordinator.pending_count(), 1);
    }

    #[test]
    fn the_coordinator_refuses_every_subject_the_durable_authority_refuses() {
        let (coordinator, audit) = audited_coordinator();
        coordinator.set_provider_available(true);
        let attempt = AttemptId::new("conversation-attempt-1");

        let mut oversized_reason = facts("c1");
        oversized_reason.reason = "r".repeat(MAX_APPROVAL_REQUEST_REASON_CHARS + 1);
        assert!(matches!(
            coordinator.publish_approval(attempt.clone(), oversized_reason),
            Err(rustx_events::runtime::interaction::InteractionFailure::Invalid)
        ));

        let cancellation =
            AgentCancellation::new(CancellationReason::UserRequested).execution_cancellation();
        let mut too_long = questionnaire_specification();
        too_long.questions[0].question = "p".repeat(MAX_QUESTION_TEXT_CHARS + 1);
        let mut duplicate_options = questionnaire_specification();
        match &mut duplicate_options.questions[0].answer {
            AnswerSpecification::SingleChoice(single) => {
                single.options[1].label = "staging".to_owned();
            }
            _ => panic!("choice question"),
        }
        let mut no_options = questionnaire_specification();
        match &mut no_options.questions[0].answer {
            AnswerSpecification::SingleChoice(single) => single.options.clear(),
            _ => panic!("choice question"),
        }
        let facts_of = |questionnaire| QuestionnaireFacts {
            invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                call_id: crate::runtime::identity::ToolCallId::new("questionnaire-call"),
            },
            requester: ask_user_requester(),
            questionnaire,
        };
        let mut anonymous = facts_of(questionnaire_specification());
        anonymous.requester.tool_name = String::new();
        for facts in [
            facts_of(too_long),
            facts_of(duplicate_options),
            facts_of(no_options),
            anonymous,
        ] {
            assert!(matches!(
                coordinator.publish_questionnaire_with_cancellation(
                    attempt.clone(),
                    facts,
                    &cancellation
                ),
                Err(rustx_events::runtime::interaction::InteractionFailure::Invalid)
            ));
        }

        assert!(
            audit.events().is_empty(),
            "no out-of-contract payload reached a durable commit attempt"
        );
        assert_eq!(coordinator.pending_count(), 0);
    }

    #[tokio::test]
    async fn an_accepted_response_is_always_a_settlement_the_store_accepts() {
        let (coordinator, audit) = audited_coordinator();
        coordinator.set_provider_available(true);
        let ticket = publish_questionnaire(&coordinator, "conversation-attempt-1")
            .expect("provider is available");
        let id = ticket.id.clone();
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let wait = coordinator.wait(ticket, cancellation.execution_cancellation());

        assert!(matches!(
            coordinator.respond(&id, single_response(9),),
            Err(InteractionError::InvalidResponse { .. })
        ));
        assert!(
            matches!(
                audit.events().as_slice(),
                [RuntimeEvent::InteractionRequested { .. }]
            ),
            "a refused response settles nothing"
        );

        coordinator
            .respond(&id, single_response(0))
            .expect("an offered choice is accepted");
        let _ = wait.await;

        let events = audit.events();
        let [
            RuntimeEvent::InteractionRequested { subject, .. },
            RuntimeEvent::InteractionSettled { settlement, .. },
        ] = events.as_slice()
        else {
            panic!("one requested fact and one settled fact, got {events:?}");
        };
        validate_interaction_settlement(subject, settlement)
            .expect("the committed pair satisfies the durable contract");
    }

    #[tokio::test]
    async fn a_failed_settled_commit_releases_the_waiter_fail_closed() {
        let (coordinator, audit) = audited_coordinator();
        coordinator.set_provider_available(true);
        let ticket = coordinator
            .publish_approval(AttemptId::new("conversation-attempt-1"), facts("c1"))
            .expect("provider is available");
        let id = ticket.id.clone();
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let wait = coordinator.wait_result(ticket, cancellation.execution_cancellation());

        audit.fail_next_settled();
        assert_eq!(
            coordinator.respond(
                &id,
                rustx_events::runtime::interaction::InteractionResponse::Approval {
                    decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
                },
            ),
            Err(InteractionError::AuditFailed {
                interaction_id: id.clone()
            })
        );
        assert_eq!(
            wait.await,
            Err(rustx_events::runtime::interaction::InteractionFailure::AuditFailed)
        );
        assert!(
            matches!(
                audit.events().as_slice(),
                [RuntimeEvent::InteractionRequested { .. }]
            ),
            "the interaction stays durably open, which is the honest record"
        );
        assert_eq!(
            coordinator.respond(
                &id,
                rustx_events::runtime::interaction::InteractionResponse::Approval {
                    decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
                },
            ),
            Err(InteractionError::NotPending { interaction_id: id }),
            "the identity is spent even though its settlement did not commit"
        );
    }

    #[tokio::test]
    async fn cancellation_settlement_is_durable_audit() {
        let (coordinator, audit) = audited_coordinator();
        coordinator.set_provider_available(true);
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let ticket = coordinator
            .publish_approval_with_cancellation(
                AttemptId::new("conversation-attempt-1"),
                facts("c1"),
                &cancellation.execution_cancellation(),
            )
            .expect("provider is available");
        assert!(cancellation.request_cancel(CancellationReason::RuntimeShutdown));
        assert_eq!(
            coordinator
                .wait(ticket, cancellation.execution_cancellation())
                .await,
            rustx_events::runtime::interaction::InteractionOutcome::Cancelled {
                reason: CancellationReason::RuntimeShutdown
            }
        );
        assert!(matches!(
            audit.events().as_slice(),
            [
                RuntimeEvent::InteractionRequested { .. },
                RuntimeEvent::InteractionSettled {
                    settlement: InteractionSettlement::Cancelled {
                        reason: CancellationReason::RuntimeShutdown
                    },
                    ..
                }
            ]
        ));
    }

    #[test]
    fn a_restarted_coordinator_reconstructs_no_pending_waiter() {
        let (first, audit) = audited_coordinator();
        first.set_provider_available(true);
        let ticket = first
            .publish_approval(AttemptId::new("conversation-attempt-1"), facts("c1"))
            .expect("provider is available");
        assert_eq!(first.pending_count(), 1);
        assert_eq!(audit.events().len(), 1, "requested, never settled");

        drop(first);
        let lifecycle = ConversationLifecycle::new();
        assert!(lifecycle.activate());
        let restarted = Arc::new(InteractionCoordinator::new(
            ConversationId::new("conv_8b34dbc2-c05e-74d7-825d-48efeace8245"),
            lifecycle,
            audit.clone(),
        ));
        restarted.set_provider_available(true);
        assert_eq!(
            restarted.pending_count(),
            0,
            "no waiter and no prompt is recreated from durable state"
        );
        assert_eq!(
            restarted.pending_snapshot(),
            [] as [rustx_events::runtime::interaction::InteractionRequest; 0]
        );

        assert_eq!(
            restarted.respond(
                &ticket.id,
                rustx_events::runtime::interaction::InteractionResponse::Approval {
                    decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
                },
            ),
            Err(InteractionError::NotPending {
                interaction_id: ticket.id.clone()
            })
        );
        let fresh = restarted
            .publish_approval(AttemptId::new("conversation-attempt-2"), facts("c2"))
            .expect("a restarted coordinator asks its own new question");
        assert_ne!(fresh.id, ticket.id);
        assert_eq!(audit.events().len(), 2);
    }

    #[tokio::test]
    async fn provider_detach_preserves_live_pending_interaction() {
        let coordinator = coordinator();
        coordinator.set_provider_available(true);
        let ticket = coordinator
            .publish_approval(AttemptId::new("conversation-attempt-1"), facts("c1"))
            .expect("provider is available");
        let id = ticket.id.clone();
        coordinator.set_provider_available(false);
        assert!(!coordinator.provider_available());
        assert_eq!(coordinator.pending_count(), 1);
        assert_eq!(coordinator.pending_snapshot()[0].id, id);

        let cancellation = AgentCancellation::new(CancellationReason::RuntimeShutdown);
        let wait = coordinator.wait(ticket, cancellation.execution_cancellation());
        coordinator.set_provider_available(true);
        coordinator
            .respond(
                &id,
                rustx_events::runtime::interaction::InteractionResponse::Approval {
                    decision: rustx_events::runtime::interaction::ApprovalDecision::Allow,
                },
            )
            .expect("reconnected provider can answer the old pending request");
        assert!(matches!(
            wait.await,
            rustx_events::runtime::interaction::InteractionOutcome::Responded {
                response: rustx_events::runtime::interaction::InteractionResponse::Approval {
                    decision: rustx_events::runtime::interaction::ApprovalDecision::Allow
                }
            }
        ));
    }

    #[test]
    fn request_response_has_no_argument_replacement_channel() {
        let coordinator = coordinator();
        coordinator.set_provider_available(true);
        let ticket = coordinator
            .publish_approval(AttemptId::new("conversation-attempt-1"), facts("c1"))
            .expect("provider is available");
        let request = coordinator.pending_snapshot().pop().expect("pending");
        assert_eq!(request.id, ticket.id);
        assert!(matches!(
            rustx_events::runtime::interaction::InteractionResponse::Approval {
                decision: rustx_events::runtime::interaction::ApprovalDecision::Allow
            },
            rustx_events::runtime::interaction::InteractionResponse::Approval { .. }
        ));
        assert_ne!(request.id.as_str(), "");
    }
}

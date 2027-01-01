use super::{AttemptId, InboundAdmissionError, InboundKind, SessionDriver, UserContentBlock};
use crate::local_runtime::config::CurrentRuntimeConfig;
use crate::runtime::hooks::lifecycle::{LifecycleHooks, PhaseIdentity, PhaseInput};
use rustx_session::hooks::{
    HookInputAction, HookSubmission, HookSubmissionReservation, HookSubmissionStatus,
};
use rustx_transcript::hooks::{HookDisposition, HookPhase};
use rustx_transcript::runtime::cancellation::CancellationSignal;
use std::sync::{Arc, OnceLock};
use tokio::sync::{Mutex, OwnedMutexGuard};

fn store_error(error: rustx_session::StoreError) -> InboundAdmissionError {
    InboundAdmissionError::Mailbox(crate::runtime::inbound::MailboxError::Durable(error))
}

fn uncertain_durability(error: &InboundAdmissionError) -> bool {
    matches!(
        error,
        InboundAdmissionError::DurabilityFailed { .. }
            | InboundAdmissionError::Mailbox(crate::runtime::inbound::MailboxError::Durable(_))
    )
}

fn ensure_new_gate(
    store: &rustx_session::Session,
    correlation: &str,
    action: &HookInputAction,
) -> Result<(), InboundAdmissionError> {
    if let Some(status) = store
        .hook_submission_status(correlation)
        .map_err(store_error)?
    {
        return Err(InboundAdmissionError::HookGate {
            reason: match status {
                HookSubmissionStatus::Rejected { reason } => reason,
                _ if matches!(action, HookInputAction::Edit { .. }) => {
                    "edit request already recorded".into()
                }
                _ => "submission already recorded; inspect its input ID".into(),
            },
        });
    }
    Ok(())
}

fn hook_event_input_id(correlation: &str) -> &str {
    correlation
        .strip_prefix("app-server:")
        .or_else(|| correlation.strip_prefix("hook-edit:"))
        .unwrap_or(correlation)
}

type PromptOrder = OnceLock<Arc<Mutex<()>>>;

// A live authorization stays ordered until its caller synchronously applies or
// displaces it. Never keep this guard while awaiting a model or turn receipt.
#[derive(Debug)]
pub(crate) struct VettedInput {
    submission: HookSubmission,
    _order: OwnedMutexGuard<()>,
}

impl std::ops::Deref for VettedInput {
    type Target = HookSubmission;
    fn deref(&self) -> &Self::Target {
        &self.submission
    }
}

pub(super) struct OpeningPrompts {
    head: Option<(HookSubmission, HookSubmissionStatus)>,
    _order: OwnedMutexGuard<()>,
}

impl OpeningPrompts {
    pub(super) fn load(
        store: &rustx_session::Session,
        order: &PromptOrder,
    ) -> Result<Option<Self>, rustx_session::StoreError> {
        Ok(store.next_hook_submission()?.map(|first| Self {
            head: Some(first),
            _order: order
                .get_or_init(Arc::default)
                .clone()
                .try_lock_owned()
                .expect("unpublished driver"),
        }))
    }
}

async fn authorize_prompt(
    hooks: &LifecycleHooks,
    store: &rustx_session::Session,
    plan: &rustx_session::hooks::HookOccurrence,
    started: std::time::Instant,
    cancel: &CancellationSignal,
    reclaim: bool,
) -> Result<(), InboundAdmissionError> {
    let key = &plan.key;
    let owner = uuid::Uuid::new_v4().to_string();
    if reclaim {
        store.recover_hook_owner(key, &owner).map_err(store_error)?;
    }
    let decision = hooks
        .chain_owned(store, plan, None, started, cancel.clone(), &owner)
        .await
        .map_err(store_error)?;
    let recorded = cancel
        .with_active(|| {
            store.record_submission_decision(key, decision.deny.as_deref(), &decision.gates)
        })
        .transpose()
        .map_err(store_error)?;
    if recorded.is_none() {
        store
            .displace_submission(key, HookDisposition::DisplacedByCancellation)
            .map_err(store_error)?;
        return Err(InboundAdmissionError::NotSteerable);
    }
    if let Some(reason) = decision.deny {
        return Err(InboundAdmissionError::HookGate { reason });
    }
    if cancel.is_cancelled() {
        store
            .displace_submission(key, HookDisposition::DisplacedByCancellation)
            .map_err(store_error)?;
        return Err(InboundAdmissionError::NotSteerable);
    }
    Ok(())
}

struct InputWaiter {
    signal: Option<rustx_transcript::runtime::cancellation::CancellationSignal>,
    store: std::sync::Arc<rustx_session::Session>,
    correlation: String,
}
impl Drop for InputWaiter {
    fn drop(&mut self) {
        if let Some(signal) = self.signal.take() {
            signal.cancel();
            if matches!(
                self.store.hook_submission_status(&self.correlation),
                Ok(Some(HookSubmissionStatus::Authorized))
            ) && let Err(error) = self
                .store
                .displace_submission(&self.correlation, HookDisposition::DisplacedByCancellation)
            {
                tracing::error!(%error,"could not retire withdrawn input authorization");
            }
        }
    }
}

impl SessionDriver {
    // Only the existing admission worker can advance these rows. Its first
    // ordinary selection runs after pending edits and steering are visible.
    pub(super) async fn activate_prompts(&self) -> bool {
        let Ok(_lease) = self.inner.lifecycle.try_enter_running() else {
            self.inner.lock_state().opening_prompts = None;
            return false;
        };
        let first = self
            .inner
            .lock_state()
            .opening_prompts
            .as_mut()
            .expect("opening prompts")
            .head
            .take();
        let result = self.drain_prompts(first).await;
        let mut state = self.inner.lock_state();
        if let Err(error) = result {
            if self.inner.lifecycle.is_running() {
                self.inner.record_durability_failure(
                    &mut state,
                    super::DurableOperation::SelectPendingBatch,
                    error.to_string(),
                );
                if !self.inner.durability_gate.is_failed() {
                    // A retry reads the current durable head, even if a write
                    // committed just before its caller observed an error.
                    return false;
                }
            }
            state.opening_prompts = None;
            return false;
        }
        state.opening_prompts = None;
        true
    }

    async fn drain_prompts(
        &self,
        mut first: Option<(HookSubmission, HookSubmissionStatus)>,
    ) -> Result<(), InboundAdmissionError> {
        loop {
            let next = match first.take() {
                Some(head) => Some(head),
                None => self
                    .inner
                    .store
                    .next_hook_submission()
                    .map_err(store_error)?,
            };
            let Some((request, status)) = next else {
                return Ok(());
            };
            self.activate_prompt(request, status).await?;
        }
    }

    async fn activate_prompt(
        &self,
        request: HookSubmission,
        status: HookSubmissionStatus,
    ) -> Result<(), InboundAdmissionError> {
        let key = request.correlation.as_str();
        let store = self.store();
        let hooks = self
            .inner
            .tool_runtime
            .hooks
            .as_ref()
            .expect("prompt handler");
        if !self.inner.lifecycle.is_running() {
            return Err(InboundAdmissionError::Shutdown);
        }
        if !store
            .prompt_applies(&request.action, &request.content)
            .map_err(store_error)?
        {
            return store
                .displace_submission(key, HookDisposition::DisplacedByRevision)
                .map_err(store_error);
        }
        match status {
            HookSubmissionStatus::Checking => {
                let plan = store
                    .read_hook_occurrence(key)
                    .map_err(store_error)?
                    .ok_or(InboundAdmissionError::InvalidInputId)?;
                match authorize_prompt(
                    hooks,
                    &store,
                    &plan,
                    std::time::Instant::now(),
                    &CancellationSignal::new(),
                    true,
                )
                .await
                {
                    Ok(()) => {}
                    Err(InboundAdmissionError::HookGate { .. }) => return Ok(()),
                    Err(error) => return Err(error),
                }
            }
            HookSubmissionStatus::Authorized => {}
            _ => return Err(InboundAdmissionError::InvalidInputId),
        }
        if !self.inner.lifecycle.is_running() {
            return Err(InboundAdmissionError::Shutdown);
        }
        let acceptance = match &request.action {
            HookInputAction::Submit
            | HookInputAction::StartOrSteer { .. }
            | HookInputAction::Queue => self
                .accept_human_input(
                    &self.inner.lock_state(),
                    request.content.clone(),
                    if matches!(request.action, HookInputAction::Queue) {
                        InboundKind::QueuedMessage
                    } else {
                        InboundKind::Message
                    },
                    key.to_owned(),
                )
                .map(|_| true),
            HookInputAction::Edit { expected } => match request.content.as_slice() {
                [UserContentBlock::Text(text)] => self
                    .inner
                    .mailbox
                    .edit_pending(expected, &text.text, Some(key))
                    .map(|outcome| {
                        matches!(
                            outcome,
                            rustx_session::PendingMutationOutcome::Applied { .. }
                        )
                    })
                    .map_err(InboundAdmissionError::Mailbox),
                _ => Ok(false),
            },
        };
        if let Err(error) = &acceptance
            && uncertain_durability(error)
        {
            return Err(error.clone());
        }
        if acceptance != Ok(true) {
            store
                .displace_submission(key, HookDisposition::DisplacedByRevision)
                .map_err(store_error)?;
        }
        Ok(())
    }

    pub(crate) fn input_target(&self) -> Option<AttemptId> {
        self.inner
            .mailbox
            .steering
            .lock()
            .expect("steering admission")
            .target
            .active()
            .cloned()
    }

    pub(crate) fn vet_human<'a>(
        &'a self,
        correlation: &'a str,
        content: &'a [UserContentBlock],
        action: HookInputAction,
    ) -> futures_util::future::BoxFuture<'a, Result<Option<VettedInput>, InboundAdmissionError>>
    {
        self.vet_input(self.store(), correlation, content, action)
    }

    fn input_hooks(&self) -> Option<(&Arc<LifecycleHooks>, Arc<CurrentRuntimeConfig>)> {
        let hooks = self.inner.tool_runtime.hooks.as_ref()?;
        let policy = hooks.policy();
        policy
            .hooks
            .iter()
            .any(|r| r.phase == HookPhase::UserPromptSubmit)
            .then_some((hooks, policy))
    }

    pub(crate) fn has_input_hooks(&self) -> bool {
        self.input_hooks().is_some()
    }

    /// The hook policy belongs to the live Session, but the reservation and
    /// decision must belong to the unpublished destination, never the source.
    pub(crate) async fn vet_branch(
        &self,
        store: std::sync::Arc<rustx_session::Session>,
        draft: &rustx_session::InboundDraft,
    ) -> Result<(), InboundAdmissionError> {
        let correlation = draft
            .correlation
            .as_deref()
            .ok_or(InboundAdmissionError::InvalidInputId)?;
        self.vet_input(store, correlation, &draft.content, HookInputAction::Submit)
            .await?;
        Ok(())
    }

    fn vet_input<'a>(
        &'a self,
        store: std::sync::Arc<rustx_session::Session>,
        correlation: &'a str,
        content: &'a [UserContentBlock],
        action: HookInputAction,
    ) -> futures_util::future::BoxFuture<'a, Result<Option<VettedInput>, InboundAdmissionError>>
    {
        Box::pin(async move {
            if content.is_empty() {
                return Err(InboundAdmissionError::EmptyContent);
            }
            let Some((hooks, policy)) = self.input_hooks() else {
                if matches!(action, HookInputAction::Edit { .. }) {
                    ensure_new_gate(&store, correlation, &action)?;
                }
                return Ok(None);
            };
            if !self.inner.lifecycle.is_activated() {
                return Err(InboundAdmissionError::Inactive);
            }
            let order = self.inner.prompt_order.get_or_init(Arc::default);
            let order = Arc::clone(order).lock_owned().await;
            if let Some(message) = self.inner.durability_failure_diagnostic() {
                return Err(InboundAdmissionError::DurabilityFailed { message });
            }
            ensure_new_gate(&store, correlation, &action)?;
            if matches!(action, HookInputAction::Edit { .. })
                && !store
                    .prompt_applies(&action, content)
                    .map_err(store_error)?
            {
                return Ok(None);
            }
            let target = match &action {
                HookInputAction::StartOrSteer { target } => target.as_ref(),
                _ => None,
            };
            let identity = PhaseIdentity {
                ledger_anchor: None,
                phase: HookPhase::UserPromptSubmit,
                conversation: store.conversation_id(),
                attempt: target,
                turn: None,
                key: correlation.to_owned(),
            };
            let input = PhaseInput {
                builtin_name: None,
                tool_id: None,
                call_id: None,
                event: serde_json::json!({"input_id":hook_event_input_id(correlation),"content":content}),
            };
            let Some(plan) = hooks.freeze(&policy, identity, &[input]).await else {
                return Ok(None);
            };
            let submission = HookSubmission {
                correlation: correlation.to_owned(),
                content: content.to_owned(),
                action,
            };
            let lease = self
                .inner
                .lifecycle
                .try_enter_running()
                .map_err(|state| match state {
                    rustx_transcript::runtime::types::ConversationLifecycleState::Inactive => {
                        InboundAdmissionError::Inactive
                    }
                    _ => InboundAdmissionError::Shutdown,
                })?;
            let started = std::time::Instant::now();
            match store
                .reserve_hook_submission(&plan, &submission, chrono::Utc::now())
                .map_err(store_error)?
            {
                HookSubmissionReservation::Reserved => {}
                HookSubmissionReservation::AlreadyRecorded => {
                    ensure_new_gate(&store, &submission.correlation, &submission.action)?;
                    return Err(InboundAdmissionError::InvalidInputId);
                }
                HookSubmissionReservation::IneligibleEdit => return Ok(None),
            }
            let hooks = hooks.clone();
            let cancel = rustx_transcript::runtime::cancellation::CancellationSignal::new();
            let mut waiter = InputWaiter {
                signal: Some(cancel.clone()),
                store: store.clone(),
                correlation: submission.correlation.clone(),
            };
            let result = tokio::spawn(async move {
                let _lease = lease;
                authorize_prompt(&hooks, &store, &plan, started, &cancel, false).await?;
                Ok::<_, InboundAdmissionError>(VettedInput {
                    submission,
                    _order: order,
                })
            })
            .await
            .map_err(|e| InboundAdmissionError::DurabilityFailed {
                message: e.to_string(),
            })?;
            waiter.signal.take();
            result.map(Some)
        })
    }

    pub(crate) fn finish_vetted<T>(
        &self,
        submission: Option<&HookSubmission>,
        result: Result<T, InboundAdmissionError>,
    ) -> Result<T, InboundAdmissionError> {
        if result
            .as_ref()
            .is_err_and(|error| !uncertain_durability(error))
            && let Some(submission) = submission
        {
            self.store()
                .displace_submission(
                    &submission.correlation,
                    HookDisposition::DisplacedByRevision,
                )
                .map_err(store_error)?;
        }
        result
    }

    pub(crate) async fn vet_turn_input(
        &self,
        correlation: &str,
        content: &[UserContentBlock],
        expected: Option<&AttemptId>,
        queued: bool,
    ) -> Result<Option<VettedInput>, InboundAdmissionError> {
        let target = self.input_target();
        if expected.is_some() && expected != target.as_ref() {
            return Err(InboundAdmissionError::StaleAttempt);
        }
        self.vet_human(
            correlation,
            content,
            if queued {
                HookInputAction::Queue
            } else {
                HookInputAction::StartOrSteer { target }
            },
        )
        .await
    }

    pub(crate) async fn vet_pending_edit(
        &self,
        expected: &rustx_session::PendingInboundRef,
        text: &str,
        correlation: String,
    ) -> Result<Option<VettedInput>, InboundAdmissionError> {
        let action = HookInputAction::Edit {
            expected: expected.clone(),
        };
        let content = vec![UserContentBlock::Text(
            rustx_transcript::message::content::TextBlock { text: text.into() },
        )];
        self.vet_human(&correlation, &content, action).await
    }
}

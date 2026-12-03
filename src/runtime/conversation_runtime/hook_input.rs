//! Human submissions are vetted outside Inbox and coordinator ownership.
use super::{
    AttemptId, ConversationRuntime, InboundAdmissionError, InboundKind, SemanticInboundClass,
    UserContentBlock, UserSource,
};
use crate::durable::hooks::{
    HookInputAction, HookSubmission, HookSubmissionReservation, HookSubmissionStatus,
};
use crate::runtime::hooks::lifecycle::{ChainDecision, PhaseIdentity, PhaseInput};
use rustx_types::hooks::{HookDisposition, HookPhase};

fn store_error(error: crate::durable::ConversationStoreError) -> InboundAdmissionError {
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
    store: &dyn crate::durable::ConversationStore,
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

fn matches_pending_edit(
    item: &crate::durable::PendingInboundItem,
    expected: &crate::durable::PendingInboundRef,
    text: &str,
) -> bool {
    item.sequence == expected.sequence
        && item.revision == expected.revision
        && item.can_edit_text(text)
}

fn hook_event_input_id(correlation: &str) -> &str {
    correlation
        .strip_prefix("app-server:")
        .or_else(|| correlation.strip_prefix("hook-edit:"))
        .unwrap_or(correlation)
}

fn conclude_live_gate(
    store: &dyn crate::durable::ConversationStore,
    key: &str,
    cancel: &crate::runtime::CancellationSignal,
    decision: ChainDecision,
) -> Result<(), InboundAdmissionError> {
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

/// Dropping a submission waiter withdraws its decision boundary while the
/// counted worker retains physical cleanup and result recording ownership.
struct InputWaiter {
    signal: Option<crate::runtime::CancellationSignal>,
    store: std::sync::Arc<dyn crate::durable::ConversationStore>,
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

impl ConversationRuntime {
    pub(super) async fn resume_hook_submissions(
        &self,
        work: Vec<(String, HookSubmission)>,
    ) -> Result<(), InboundAdmissionError> {
        let store = self.store();
        let Some(hooks) = &self.inner.tool_runtime.hooks else {
            return Ok(());
        };
        for (key, request) in work {
            if !self.inner.lifecycle.is_running() {
                return Err(InboundAdmissionError::Shutdown);
            }
            let valid = match &request.action {
                HookInputAction::StartOrSteer { target } => self.input_target() == *target,
                HookInputAction::Edit { expected } => match request.content.as_slice() {
                    [UserContentBlock::Text(text)] => store
                        .load_pending()
                        .map_err(store_error)?
                        .iter()
                        .any(|item| matches_pending_edit(item, expected, &text.text)),
                    _ => false,
                },
                _ => true,
            };
            if !valid {
                store
                    .displace_submission(&key, HookDisposition::DisplacedByRevision)
                    .map_err(store_error)?;
                continue;
            }
            if store.hook_submission_status(&key).map_err(store_error)?
                == Some(HookSubmissionStatus::Checking)
            {
                let plan = store
                    .read_hook_occurrence(&key)
                    .map_err(store_error)?
                    .ok_or(InboundAdmissionError::InvalidInputId)?;
                hooks
                    .recover_input(&*store, &plan)
                    .await
                    .map_err(store_error)?;
            }
            if store.hook_submission_status(&key).map_err(store_error)?
                != Some(HookSubmissionStatus::Authorized)
            {
                continue;
            }
            let acceptance = match &request.action {
                HookInputAction::Submit => self
                    .accept_sourced_inbound_locked(
                        &self.inner.lock_state(),
                        UserSource::Human,
                        request.content.clone(),
                        SemanticInboundClass::Ordinary,
                        InboundKind::Message,
                        Some(key.clone()),
                    )
                    .map(|_| true),
                HookInputAction::StartOrSteer { target } => self
                    .start_or_steer_vetted(
                        request.content.clone(),
                        target.as_ref(),
                        key.strip_prefix("app-server:")
                            .ok_or(InboundAdmissionError::InvalidInputId)?,
                        Some(&request),
                    )
                    .map(|_| true),
                HookInputAction::Queue => self
                    .queue_inbound(
                        request.content.clone(),
                        key.strip_prefix("app-server:")
                            .ok_or(InboundAdmissionError::InvalidInputId)?,
                    )
                    .map(|_| true),
                HookInputAction::Edit { expected } => match request.content.as_slice() {
                    [UserContentBlock::Text(text)] => self
                        .inner
                        .mailbox
                        .edit_pending(expected, &text.text, Some(&key))
                        .map(|outcome| {
                            matches!(
                                outcome,
                                crate::durable::PendingMutationOutcome::Applied { .. }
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
                    .displace_submission(&key, HookDisposition::DisplacedByRevision)
                    .map_err(store_error)?;
            }
        }
        Ok(())
    }

    pub(crate) fn input_target(&self) -> Option<AttemptId> {
        self.inner
            .lock_state()
            .foreground
            .slot
            .as_attempt()
            .map(|active| active.attempt_id.clone())
    }

    pub(crate) fn vet_human<'a>(
        &'a self,
        correlation: String,
        content: &'a [UserContentBlock],
        action: HookInputAction,
    ) -> futures_util::future::BoxFuture<'a, Result<Option<HookSubmission>, InboundAdmissionError>>
    {
        Box::pin(async move {
            if content.is_empty() {
                return Err(InboundAdmissionError::EmptyContent);
            }
            let Some(hooks) = self.inner.tool_runtime.hooks.as_ref() else {
                return Ok(None);
            };
            let policy = hooks.policy();
            if !policy
                .hooks
                .iter()
                .any(|r| r.phase == HookPhase::UserPromptSubmit)
            {
                return Ok(None);
            }
            let store = self.store();
            ensure_new_gate(&*store, &correlation, &action)?;
            let target = match &action {
                HookInputAction::StartOrSteer { target } => target.clone(),
                _ => None,
            };
            let key = correlation.clone();
            let identity = PhaseIdentity {
                ledger_anchor: None,
                phase: HookPhase::UserPromptSubmit,
                conversation: &self.inner.conversation_id,
                attempt: target.as_ref(),
                turn: None,
                key: key.clone(),
            };
            let input = PhaseInput {
                builtin_name: None,
                tool_id: None,
                call_id: None,
                event: serde_json::json!({"input_id":hook_event_input_id(&correlation),"content":content}),
            };
            let Some(plan) = hooks.freeze(&policy, identity, &[input]).await else {
                return Ok(None);
            };
            let submission = HookSubmission {
                correlation,
                content: content.to_owned(),
                action,
            };
            let lease = self
                .inner
                .lifecycle
                .try_enter_running()
                .map_err(|state| match state {
                    crate::runtime::types::ConversationLifecycleState::Inactive => {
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
                    ensure_new_gate(&*store, &key, &submission.action)?;
                    return Err(InboundAdmissionError::InvalidInputId);
                }
                HookSubmissionReservation::IneligibleEdit => return Ok(None),
            }
            let hooks = hooks.clone();
            let cancel = crate::runtime::CancellationSignal::new();
            let mut waiter = InputWaiter {
                signal: Some(cancel.clone()),
                store: store.clone(),
                correlation: key.clone(),
            };
            let result = tokio::spawn(async move {
                let _lease = lease;
                let decision = hooks
                    .chain(&*store, &plan, None, started, cancel.clone())
                    .await
                    .map_err(store_error)?;
                conclude_live_gate(&*store, &key, &cancel, decision)
            })
            .await
            .map_err(|e| InboundAdmissionError::DurabilityFailed {
                message: e.to_string(),
            })?;
            waiter.signal.take();
            result?;
            Ok(Some(submission))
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
        input_id: &str,
        content: &[UserContentBlock],
        expected: Option<&AttemptId>,
        queued: bool,
    ) -> Result<Option<HookSubmission>, InboundAdmissionError> {
        let target = self.input_target();
        if expected.is_some() && expected != target.as_ref() {
            return Err(InboundAdmissionError::StaleAttempt);
        }
        self.vet_human(
            super::admission::input_correlation(input_id)?,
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
        expected: &crate::durable::PendingInboundRef,
        text: &str,
        correlation: String,
    ) -> Result<Option<HookSubmission>, InboundAdmissionError> {
        let action = HookInputAction::Edit {
            expected: expected.clone(),
        };
        let store = self.store();
        ensure_new_gate(&*store, &correlation, &action)?;
        let Some(hooks) = &self.inner.tool_runtime.hooks else {
            return Ok(None);
        };
        if !hooks
            .policy()
            .hooks
            .iter()
            .any(|r| r.phase == HookPhase::UserPromptSubmit)
        {
            return Ok(None);
        }
        let content = vec![UserContentBlock::Text(crate::message::content::TextBlock {
            text: text.into(),
        })];
        let rows = store.load_pending().map_err(store_error)?;
        if rows
            .iter()
            .all(|r| !matches_pending_edit(r, expected, text) || r.message.content == content)
        {
            return Ok(None);
        }
        self.vet_human(correlation, &content, action).await
    }
}

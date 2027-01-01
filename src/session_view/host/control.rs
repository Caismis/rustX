use super::super::projection::views::background_view;
use super::{
    Arc, AttachmentId, AttachmentState, CancelAttemptError, ClientInner, InboundAdmissionError,
    InspectionAnswer, InteractionRef, InteractionResponse, ManualCompactionError, ModelUpdateError,
    RoutedInteractionError, SessionModelConfig, ToolExecutionId, ViewError,
};

type JobTail<T> = futures_util::future::BoxFuture<'static, Result<T, ViewError>>;

fn job_control_error(
    job_id: crate::runtime::identity::JobId,
    error: crate::tools::background::JobControlError,
) -> ViewError {
    use crate::tools::background::JobControlError;
    match error {
        JobControlError::UnknownJob => ViewError::UnknownJob { job_id },
        JobControlError::PublicationAbandoned => {
            ViewError::SupervisedJobPublicationAbandoned { job_id }
        }
        JobControlError::SettlementUnconfirmed(message) => {
            ViewError::JobSettlementUnconfirmed { job_id, message }
        }
        JobControlError::Unavailable(message) => ViewError::ObservationUnavailable { message },
    }
}

pub(super) fn agent_control_error(
    id: &crate::runtime::identity::AgentId,
    error: crate::runtime::subagent::AgentControlError,
) -> ViewError {
    match error {
        crate::runtime::subagent::AgentControlError::NotDelivered => ViewError::AgentNotDelivered {
            agent_id: id.clone(),
        },
        crate::runtime::subagent::AgentControlError::DeliveryUnknown => {
            ViewError::AgentDeliveryUnknown {
                agent_id: id.clone(),
            }
        }
        crate::runtime::subagent::AgentControlError::Stopping => ViewError::AgentStopping {
            agent_id: id.clone(),
        },
        crate::runtime::subagent::AgentControlError::Unknown(agent_id) => {
            ViewError::UnknownAgent { agent_id }
        }
        crate::runtime::subagent::AgentControlError::Settlement => ViewError::AgentSettlement {
            agent_id: id.clone(),
        },
        error => ViewError::InvalidState {
            message: error.to_string(),
        },
    }
}

pub(crate) enum InputMode {
    Start,
    Steer(crate::runtime::identity::AttemptId),
    Queue,
}

#[derive(Debug)]
pub(crate) enum InputReceipt {
    Queued(crate::runtime::driver::InboundAdmission),
    Turn {
        accepted: crate::runtime::driver::InboundAdmission,
        turn_id: crate::runtime::identity::AttemptId,
        started: bool,
    },
}

impl crate::session_view::RuntimeAttachment {
    pub(crate) async fn edit_queued_input(
        &self,
        edit_id: &str,
        expected: &rustx_session::PendingInboundRef,
        text: &str,
    ) -> Result<rustx_session::PendingMutationOutcome, ViewError> {
        let correlation = rustx_session::hooks::edit_correlation(edit_id).ok_or_else(|| {
            ViewError::InvalidRequest {
                message: "invalid queued edit ID".into(),
            }
        })?;
        let owner = self.with_control_authority(|owner| Ok(owner.clone()))?;
        let vetted = owner.vet_edit(expected, text, correlation.clone()).await?;
        let result =
            self.with_control_authority(|owner| owner.edit_pending(expected, text, &correlation));
        if !matches!(
            result,
            Ok(rustx_session::PendingMutationOutcome::Applied { .. })
        ) {
            owner.discard_vetted_input(vetted.as_deref())?;
        }
        result
    }
}

impl ClientInner {
    pub(crate) fn lifecycle(
        &self,
    ) -> Option<rustx_transcript::runtime::types::ConversationLifecycle> {
        self.runtime
            .as_ref()
            .map(crate::runtime::driver::SessionDriver::lifecycle)
    }

    pub(crate) fn with_pending_interaction_header<T>(
        &self,
        interaction: &InteractionRef,
        publish: impl FnOnce(&crate::observation::interaction::ViewInteractionHeader) -> T,
    ) -> Option<T> {
        self.runtime
            .as_ref()?
            .with_pending_interaction_header(interaction, publish)
    }

    pub(crate) fn pending_interaction_headers(
        &self,
    ) -> Vec<crate::observation::interaction::ViewInteractionHeader> {
        self.runtime.as_ref().map_or_else(
            Vec::new,
            crate::runtime::driver::SessionDriver::pending_interaction_headers,
        )
    }
    pub(crate) async fn submit_input(
        &self,
        content: Vec<rustx_transcript::message::types::UserContentBlock>,
        correlation: String,
        mode: InputMode,
    ) -> Result<InputReceipt, ViewError> {
        let expected = match &mode {
            InputMode::Steer(attempt) => Some(attempt),
            InputMode::Start | InputMode::Queue => None,
        };
        self.ensure_writable_runtime()?;
        let runtime = self.runtime.as_ref().expect("writable runtime");
        let vetted = runtime
            .vet_turn_input(
                &correlation,
                &content,
                expected,
                matches!(mode, InputMode::Queue),
            )
            .await
            .map_err(|error| admit_turn_error(error, expected.is_some()))?;
        let rollback = |error| {
            self.discard_vetted_input(vetted.as_deref())
                .err()
                .unwrap_or(error)
        };
        if matches!(mode, InputMode::Queue) {
            return runtime
                .queue_inbound(content, correlation)
                .map(InputReceipt::Queued)
                .map_err(input_admission_error)
                .map_err(rollback);
        }
        let admission = runtime
            .start_or_steer_vetted(content, expected, correlation, vetted.as_deref())
            .map_err(|error| admit_turn_error(error, expected.is_some()))
            .map_err(rollback)?;
        drop(vetted);
        let turn_id = tokio::time::timeout(std::time::Duration::from_secs(30), admission.attempt)
            .await
            .map_err(|_| ViewError::OutcomeUnknown)?
            .map_err(|_| ViewError::OutcomeUnknown)?;
        Ok(InputReceipt::Turn {
            accepted: admission.accepted,
            turn_id,
            started: admission.started,
        })
    }

    fn discard_vetted_input(
        &self,
        vetted: Option<&rustx_session::hooks::HookSubmission>,
    ) -> Result<(), ViewError> {
        if let Some(vetted) = vetted {
            self.runtime
                .as_ref()
                .expect("writable runtime")
                .store()
                .displace_submission(
                    &vetted.correlation,
                    rustx_transcript::hooks::HookDisposition::DisplacedByRevision,
                )
                .map_err(|e| ViewError::InvalidState {
                    message: e.to_string(),
                })?;
        }
        Ok(())
    }
    pub(crate) fn interrupt_turn(
        &self,
        expected: &crate::runtime::identity::AttemptId,
    ) -> Result<crate::runtime::identity::AttemptId, ViewError> {
        self.ensure_writable_runtime()?;
        self.runtime
            .as_ref()
            .expect("writable runtime")
            .cancel_current_attempt(expected)
            .map_err(|error| match error {
                CancelAttemptError::NoCurrentAttempt => ViewError::NoCurrentAttempt,
                CancelAttemptError::PauseFailed { diagnostic } => ViewError::InvalidState {
                    message: diagnostic,
                },
            })
    }
    pub(crate) fn workspace_changes(&self) -> Option<Arc<crate::workspace_changes::ChangesStore>> {
        self.runtime
            .as_ref()
            .map(|runtime| Arc::clone(&runtime.tool_runtime().workspace_changes))
    }
    pub(crate) fn inspection_identity(
        &self,
        attachment_id: super::AttachmentId,
    ) -> InspectionAnswer {
        InspectionAnswer::Identity {
            attachment_id,
            conversation_id: self.conversation_id.clone(),
            agent_id: self.agent_id.clone(),
            activation_id: self
                .state
                .lock()
                .expect("inspection scope")
                .projection
                .activation_id()
                .cloned(),
            read_only: true,
        }
    }

    pub(crate) fn admit_attachment_identity(
        self: &Arc<Self>,
        read_only_attachment: bool,
    ) -> Result<super::super::attachment::RuntimeAttachment, ViewError> {
        self.ensure_worker();
        let read_only_attachment = self.read_only || read_only_attachment;
        let mut state = self.state.lock().expect("native projection lock");
        let sequence = state
            .next_attachment_seq
            .checked_add(1)
            .ok_or(ViewError::ProjectionExhausted)?;
        let attachment_id = AttachmentId::new(format!("attachment-{sequence}"));
        let authority = Arc::new(super::Mutex::new(true));
        let admission = AttachmentState {
            view: None,
            authority: authority.clone(),
            subscriber_id: None,
        };
        state.next_attachment_seq = sequence;
        state.attachments.insert(attachment_id.clone(), admission);
        drop(state);
        Ok(super::super::attachment::RuntimeAttachment::new(
            attachment_id,
            self,
            read_only_attachment,
            authority,
        ))
    }

    #[cfg(test)]
    pub(crate) fn inspection_subscriber_for_test(
        &self,
        attachment_id: &AttachmentId,
    ) -> Option<u64> {
        self.state
            .lock()
            .expect("native projection lock")
            .attachments
            .get(attachment_id)
            .and_then(|attachment| attachment.subscriber_id)
    }

    pub(crate) fn detach(&self, attachment_id: &AttachmentId) {
        let authority = {
            let state = self.state.lock().expect("native projection lock");
            let attachment = state.attachments.get(attachment_id);
            let Some(attachment) = attachment else { return };
            attachment.authority.clone()
        };
        let mut current = authority.lock().expect("attachment authority");
        *current = false;
        let mut state = self.state.lock().expect("native projection lock");
        let Some(attachment) = state.attachments.remove(attachment_id) else {
            return;
        };
        if let Some(subscriber_id) = attachment.subscriber_id {
            state.projection.remove_subscriber(subscriber_id);
        }
    }

    pub(crate) async fn submit_inbound(
        &self,
        content: Vec<rustx_transcript::message::types::UserContentBlock>,
    ) -> Result<crate::runtime::driver::InboundAdmission, ViewError> {
        if content.iter().any(|b| {
            !matches!(
                b,
                rustx_transcript::message::types::UserContentBlock::Text(_)
            )
        }) {
            return Err(ViewError::InvalidRequest {
                message: "user uploads require server-issued Session receipts".into(),
            });
        }
        self.submit_session_inbound(content).await
    }

    async fn vet_edit(
        &self,
        expected: &rustx_session::PendingInboundRef,
        text: &str,
        correlation: String,
    ) -> Result<Option<crate::runtime::driver::VettedInput>, ViewError> {
        self.ensure_writable_runtime()?;
        self.runtime
            .as_ref()
            .expect("writable runtime")
            .vet_pending_edit(expected, text, correlation)
            .await
            .map_err(input_admission_error)
    }

    fn edit_pending(
        &self,
        expected: &rustx_session::PendingInboundRef,
        text: &str,
        correlation: &str,
    ) -> Result<rustx_session::PendingMutationOutcome, ViewError> {
        self.ensure_writable_runtime()?;
        Ok(self
            .runtime
            .as_ref()
            .expect("writable runtime")
            .tool_runtime()
            .mailbox()
            .edit_pending(expected, text, Some(correlation))
            .unwrap_or(rustx_session::PendingMutationOutcome::DurabilityUncertain))
    }

    pub(crate) fn remove_pending(
        &self,
        expected: &rustx_session::PendingInboundRef,
    ) -> Result<rustx_session::PendingMutationOutcome, ViewError> {
        self.ensure_writable_runtime()?;
        let runtime = self.runtime.as_ref().expect("writable runtime");
        Ok(runtime
            .tool_runtime()
            .mailbox()
            .remove_pending(expected)
            .unwrap_or(rustx_session::PendingMutationOutcome::DurabilityUncertain))
    }

    pub(crate) fn steer_queued(
        &self,
        expected: &crate::runtime::identity::AttemptId,
        scope: &rustx_session::PendingSteerScope,
    ) -> Result<rustx_session::PendingMutationOutcome, ViewError> {
        self.ensure_writable_runtime()?;
        match self
            .runtime
            .as_ref()
            .expect("writable runtime")
            .steer_queued(expected, scope)
        {
            Ok(outcome) => Ok(outcome),
            Err(InboundAdmissionError::Mailbox(_)) => {
                Ok(rustx_session::PendingMutationOutcome::DurabilityUncertain)
            }
            Err(error) => Err(input_admission_error(error)),
        }
    }

    pub(crate) async fn submit_session_inbound(
        &self,
        content: Vec<rustx_transcript::message::types::UserContentBlock>,
    ) -> Result<crate::runtime::driver::InboundAdmission, ViewError> {
        self.ensure_writable_runtime()?;
        let runtime = self
            .runtime
            .as_ref()
            .expect("a writable session view host has a runtime");
        runtime
            .submit_inbound(content)
            .await
            .map_err(|error| match error {
                InboundAdmissionError::Shutdown => ViewError::RuntimeShutdown,
                InboundAdmissionError::Inactive => ViewError::InvalidState {
                    message: "the conversation runtime is not activated".to_owned(),
                },
                InboundAdmissionError::EmptyContent => ViewError::InvalidRequest {
                    message: "inbound content must not be empty".to_owned(),
                },
                InboundAdmissionError::DurabilityFailed { message } => {
                    ViewError::InvalidState { message }
                }
                InboundAdmissionError::Mailbox(error) => ViewError::InvalidState {
                    message: error.to_string(),
                },
                error @ InboundAdmissionError::ModelUnavailable { .. } => {
                    ViewError::InvalidModelConfiguration {
                        message: error.to_string(),
                    }
                }
                error @ (InboundAdmissionError::HookGate { .. }
                | InboundAdmissionError::GuidanceSealed
                | InboundAdmissionError::StaleAttempt
                | InboundAdmissionError::NotSteerable
                | InboundAdmissionError::InvalidInputId) => ViewError::InvalidState {
                    message: error.to_string(),
                },
            })
    }

    pub(crate) fn cancel_current_attempt(
        &self,
    ) -> Result<crate::runtime::identity::AttemptId, ViewError> {
        self.ensure_writable_runtime()?;
        let result = self
            .runtime
            .as_ref()
            .expect("a writable session view host has a runtime")
            .cancel_active_attempt();
        #[cfg(test)]
        if let Some(hook) = self.cancellation_receipt_hook.lock().unwrap().take() {
            hook();
        }
        match result {
            Ok(attempt_id) => Ok(attempt_id),
            Err(CancelAttemptError::NoCurrentAttempt) => Err(ViewError::NoCurrentAttempt),
            Err(CancelAttemptError::PauseFailed { diagnostic }) => Err(ViewError::InvalidState {
                message: format!(
                    "the attempt was cancelled, but automatic admission could not be durably paused: {diagnostic}"
                ),
            }),
        }
    }

    pub(crate) async fn compact_context(
        &self,
        request_id: Option<crate::runtime::identity::ManualCompactionRequestId>,
        instructions: Option<String>,
    ) -> Result<Option<crate::observation::head::ViewCompaction>, ViewError> {
        self.ensure_writable_runtime()?;
        let handle = self
            .runtime
            .as_ref()
            .expect("a writable session view host has a runtime")
            .admit_compaction(request_id, instructions)
            .map_err(Self::compaction_error)?;
        #[cfg(test)]
        let gate = self.manual_compaction_response_gate.lock().unwrap().take();
        Self::finish_compaction(
            handle,
            #[cfg(test)]
            gate,
        )
        .await
    }

    pub(crate) fn admit_compaction_transfer(
        &self,
        request_id: Option<crate::runtime::identity::ManualCompactionRequestId>,
        instructions: Option<String>,
    ) -> Result<
        futures_util::future::BoxFuture<
            'static,
            Result<Option<crate::observation::head::ViewCompaction>, ViewError>,
        >,
        ViewError,
    > {
        self.ensure_writable_runtime()?;
        let handle = self
            .runtime
            .as_ref()
            .expect("writable runtime")
            .admit_compaction(request_id, instructions)
            .map_err(Self::compaction_error)?;
        Ok(Box::pin(Self::finish_compaction(
            handle,
            #[cfg(test)]
            self.manual_compaction_response_gate.lock().unwrap().take(),
        )))
    }

    #[cfg(test)]
    pub(crate) fn hold_compaction_response_for_test(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<crate::runtime::driver::ManualCompactionOutcome>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (committed, receipt) = tokio::sync::oneshot::channel();
        let (release, held) = tokio::sync::oneshot::channel();
        assert!(
            self.manual_compaction_response_gate
                .lock()
                .unwrap()
                .replace((committed, held))
                .is_none()
        );
        (receipt, release)
    }

    fn compaction_error(error: ManualCompactionError) -> ViewError {
        match error {
            ManualCompactionError::Inactive | ManualCompactionError::Busy => {
                ViewError::InvalidState {
                    message: error.to_string(),
                }
            }
            ManualCompactionError::InvalidInstructions => ViewError::InvalidRequest {
                message: error.to_string(),
            },
            ManualCompactionError::Shutdown => ViewError::RuntimeShutdown,
            ManualCompactionError::ModelUnavailable { .. } => {
                ViewError::InvalidModelConfiguration {
                    message: error.to_string(),
                }
            }
            ManualCompactionError::DurabilityFailed { message }
            | ManualCompactionError::Durable { message } => ViewError::InvalidState { message },
            ManualCompactionError::Context(context)
                if matches!(
                    context.kind,
                    rustx_model::context::error::ContextErrorKind::NoProgress
                        | rustx_model::context::error::ContextErrorKind::CannotFit
                        | rustx_model::context::error::ContextErrorKind::AuxiliaryBusy
                        | rustx_model::context::error::ContextErrorKind::AuxiliaryLifecycleBusy
                ) =>
            {
                ViewError::InvalidState {
                    message: context.message,
                }
            }
            ManualCompactionError::Context(context) => ViewError::RuntimeFailure {
                message: context.message,
            },
        }
    }

    async fn finish_compaction(
        handle: crate::runtime::driver::ManualCompactionHandle,
        #[cfg(test)] gate: Option<super::ManualCompactionResponseGate>,
    ) -> Result<Option<crate::observation::head::ViewCompaction>, ViewError> {
        let outcome = handle.wait().await.map_err(Self::compaction_error)?;
        #[cfg(test)]
        if let Some((committed, release)) = gate {
            let _ = committed.send(outcome.clone());
            let _ = release.await;
        }
        Ok(match outcome {
            crate::runtime::driver::ManualCompactionOutcome::Compacted {
                operation_id,
                generation,
                checkpoint_id,
                activation_id,
                tokens_before,
                estimated_tokens_after,
            } => Some(crate::observation::head::ViewCompaction {
                operation_id,
                generation,
                checkpoint_id,
                activation_id,
                tokens_before,
                estimated_tokens_after,
            }),
            crate::runtime::driver::ManualCompactionOutcome::Skipped => None,
        })
    }

    pub(crate) async fn respond_interaction(
        &self,
        interaction: &InteractionRef,
        response: InteractionResponse,
    ) -> Result<rustx_events::runtime::interaction::InteractionRef, ViewError> {
        self.ensure_writable_runtime()?;
        self.runtime
            .as_ref()
            .expect("a writable session view host has a runtime")
            .respond_interaction(interaction, response)
            .await
            .map(|()| interaction.clone())
            .map_err(|error| match error {
                RoutedInteractionError::NotPending { interaction } => {
                    ViewError::InteractionNotPending { interaction }
                }
                RoutedInteractionError::InvalidResponse { message } => {
                    ViewError::InteractionInvalidResponse { message }
                }
                RoutedInteractionError::AuditFailed { interaction } => {
                    ViewError::InteractionAuditFailed { interaction }
                }
            })
    }

    pub(crate) async fn cancel_interaction(
        &self,
        interaction: &InteractionRef,
    ) -> Result<rustx_events::runtime::interaction::InteractionRef, ViewError> {
        self.ensure_writable_runtime()?;
        self.runtime
            .as_ref()
            .expect("writable runtime")
            .control_interaction(
                interaction,
                rustx_events::runtime::interaction::InteractionControl::Cancel,
            )
            .await
            .map(|()| interaction.clone())
            .map_err(|error| match error {
                RoutedInteractionError::NotPending { interaction } => {
                    ViewError::InteractionNotPending { interaction }
                }
                RoutedInteractionError::InvalidResponse { message } => {
                    ViewError::InteractionInvalidResponse { message }
                }
                RoutedInteractionError::AuditFailed { interaction } => {
                    ViewError::InteractionAuditFailed { interaction }
                }
            })
    }

    pub(crate) fn goal_control(
        &self,
        control: rustx_events::goal_lifecycle::GoalControl,
    ) -> Result<rustx_events::goal_lifecycle::GoalView, ViewError> {
        let runtime = self
            .runtime
            .as_ref()
            .ok_or_else(|| ViewError::InvalidState {
                message: "No live Goal capability in historical inspection".to_owned(),
            })?;
        runtime
            .control_goal(control)
            .map_err(|message| ViewError::InvalidRequest { message })
    }

    pub(crate) fn model_get(
        &self,
    ) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        self.domain_page("model", 0, 32)
    }

    pub(crate) fn model_set(&self, config: SessionModelConfig) -> Result<(), ViewError> {
        self.ensure_writable_runtime()?;
        let state = self.lock_state();
        state.projection.base_snapshot_checked()?;
        drop(state);
        self.runtime
            .as_ref()
            .expect("a writable session view host has a runtime")
            .model_set(config)
            .map_err(|error| match error {
                ModelUpdateError::SessionOwned => ViewError::InvalidState {
                    message: "Session model selection requires the native Session owner".to_owned(),
                },
                ModelUpdateError::Conflict => ViewError::ModelSelectionConflict,
                ModelUpdateError::Inactive => ViewError::InvalidState {
                    message: "the conversation runtime is not activated".to_owned(),
                },
                ModelUpdateError::InvalidConfiguration(message) => {
                    ViewError::InvalidModelConfiguration { message }
                }
                ModelUpdateError::DurabilityFailed { message } => {
                    ViewError::InvalidState { message }
                }
            })?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn job_status(
        &self,
        id: &ToolExecutionId,
    ) -> Result<super::super::snapshot::ViewJob, ViewError> {
        let snapshot = self
            .runtime
            .as_ref()
            .and_then(|r| r.background_status(id))
            .ok_or_else(|| ViewError::UnknownBackgroundExecution {
                execution_id: id.clone(),
            })?;
        Ok(background_view(&snapshot))
    }

    fn job_registry(
        &self,
    ) -> Result<&crate::tools::background::ConversationBackgroundRegistry, ViewError> {
        self.runtime
            .as_ref()
            .map(crate::runtime::driver::SessionDriver::background_registry)
            .ok_or(ViewError::RuntimeShutdown)
    }

    pub(crate) fn supervised_jobs(
        &self,
        offset: usize,
    ) -> Result<crate::session_view::types::SupervisedJobs, ViewError> {
        if offset as u64 > rustx_observation::content::CONTENT_SAFE_INTEGER_MAX {
            return Err(ViewError::InvalidRequest {
                message: "Job offset exceeds the exact integer domain".into(),
            });
        }
        let list = self.job_registry()?.job_list().map_err(|error| {
            let message = match error {
                crate::tools::background::JobControlError::Unavailable(message) => message,
                _ => "Job supervision is unavailable".into(),
            };
            ViewError::ObservationUnavailable { message }
        })?;
        let mut remaining = crate::observation::bounded::CHECKPOINT_TARGET_BYTES;
        let mut jobs = Vec::new();
        let mut next_offset = None;
        for (index, job) in list.jobs.into_iter().enumerate().skip(offset) {
            let Some(bytes) =
                crate::observation::bounded::bounded_len(&job, remaining.saturating_sub(1))
            else {
                if jobs.is_empty() {
                    return Err(ViewError::ObservationCapacityExceeded);
                }
                next_offset = Some(index);
                break;
            };
            remaining -= bytes + 1;
            jobs.push(job);
        }
        Ok(crate::session_view::types::SupervisedJobs { jobs, next_offset })
    }

    pub(crate) fn admit_job_output(
        &self,
        id: crate::runtime::identity::JobId,
        wait: bool,
        timeout_seconds: Option<rustx_execution_protocol::Seconds>,
    ) -> Result<JobTail<rustx_transcript::tools::background::JobOutput>, ViewError> {
        let timeout = timeout_seconds.map_or(
            std::time::Duration::from_secs(30),
            rustx_execution_protocol::Seconds::duration,
        );
        let deadline = tokio::time::Instant::now()
            .checked_add(timeout)
            .filter(|_| !timeout.is_zero())
            .ok_or_else(|| ViewError::InvalidRequest {
                message: "Job timeout_seconds must be positive and fit the clock range".into(),
            })?;
        let registry = self.job_registry()?.clone();
        Ok(Box::pin(async move {
            registry
                .job_output(id, wait.then_some(deadline))
                .await
                .map_err(|error| job_control_error(id, error))
        }))
    }

    pub(crate) fn admit_job_kill(
        &self,
        id: crate::runtime::identity::JobId,
        reason: Option<String>,
    ) -> Result<JobTail<rustx_transcript::tools::background::JobKill>, ViewError> {
        self.ensure_writable_runtime()?;
        let registry = self.job_registry()?.clone();
        Ok(Box::pin(async move {
            registry
                .job_kill(id, reason.as_deref())
                .await
                .map_err(|error| job_control_error(id, error))
        }))
    }

    pub(crate) fn job_status_page(
        &self,
        id: &ToolExecutionId,
    ) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        if !self
            .runtime
            .as_ref()
            .is_some_and(|runtime| runtime.background_registry().contains_execution(id))
        {
            return Err(ViewError::UnknownBackgroundExecution {
                execution_id: id.clone(),
            });
        }
        self.domain_page(&format!("jobs.{id}"), 0, 32)
    }

    pub(crate) fn job_list(
        &self,
        active_only: bool,
        cursor: Option<&str>,
    ) -> Result<crate::session_view::snapshot::ViewJobPage, ViewError> {
        let listing = self
            .runtime
            .as_ref()
            .ok_or(ViewError::RuntimeShutdown)?
            .background_registry()
            .listing_page(active_only, cursor)
            .map_err(|message| ViewError::InvalidRequest {
                message: message.into(),
            })?;
        Ok(super::super::snapshot::ViewJobPage {
            jobs: listing.snapshots.iter().map(background_view).collect(),
            returned: listing.returned,
            matched: listing.matched as u64,
            limit: listing.limit,
            truncated: listing.truncated,
            next_cursor: listing.next_cursor,
        })
    }

    pub(crate) fn job_cancel_intent(
        &self,
        id: &ToolExecutionId,
    ) -> Result<crate::runtime::identity::ToolExecutionId, ViewError> {
        self.ensure_writable_runtime()?;
        let runtime = self.runtime.as_ref().ok_or(ViewError::RuntimeShutdown)?;
        let job_id = runtime
            .background_cancel_intent(id)
            .map_err(|_| ViewError::RuntimeShutdown)?
            .ok_or_else(|| ViewError::UnknownBackgroundExecution {
                execution_id: id.clone(),
            })?;
        Ok(job_id)
    }

    pub(crate) fn admit_job_wait(
        &self,
        id: &ToolExecutionId,
    ) -> Result<
        futures_util::future::BoxFuture<
            'static,
            Result<crate::session_view::types::JobOutcome, ViewError>,
        >,
        ViewError,
    > {
        let background = self
            .runtime
            .as_ref()
            .ok_or_else(|| ViewError::UnknownBackgroundExecution {
                execution_id: id.clone(),
            })?
            .background_registry();
        if !background.contains_execution(id) {
            return Err(ViewError::UnknownBackgroundExecution {
                execution_id: id.clone(),
            });
        }
        let wait = background.wait_until_terminal(id);
        let id = id.clone();
        Ok(Box::pin(async move {
            let snapshot = wait.await.map_err(|error| match error {
                crate::tools::background::BackgroundWaitError::UnknownJob => {
                    ViewError::UnknownBackgroundExecution {
                        execution_id: id.clone(),
                    }
                }
                crate::tools::background::BackgroundWaitError::PublicationAbandoned => {
                    ViewError::JobPublicationAbandoned { job_id: id.clone() }
                }
            })?;
            Ok(crate::session_view::types::JobOutcome {
                job_id: snapshot.execution_id.clone(),
                state: snapshot.state,
            })
        }))
    }

    pub(crate) async fn job_wait(
        &self,
        id: &ToolExecutionId,
    ) -> Result<crate::session_view::types::JobOutcome, ViewError> {
        self.admit_job_wait(id)?.await
    }

    pub(super) fn ensure_writable_runtime(&self) -> Result<(), ViewError> {
        if self.read_only {
            return Err(ViewError::InvalidState {
                message: "conversation inspection is read-only".to_owned(),
            });
        }
        if self.runtime.is_none() {
            return Err(ViewError::InvalidState {
                message: "the conversation runtime is unavailable".to_owned(),
            });
        }
        Ok(())
    }

    pub(crate) fn capability(
        &self,
    ) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        self.domain_page("capabilities", 0, 32)
    }

    /// Reads the safe public model catalog through the conversation
    /// runtime's authoritative session model state.
    ///
    /// It never carries a credential value, an adapter, or a provider HTTP
    /// client.
    ///
    /// # Errors
    ///
    /// Returns [`ViewError::ProjectionExhausted`] when the
    /// observation stream is over.
    pub(crate) fn model_catalog(
        &self,
    ) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        self.domain_page("model_catalog.models", 0, 32)
    }
}

fn admit_turn_error(error: InboundAdmissionError, steering: bool) -> ViewError {
    if steering
        && matches!(
            error,
            InboundAdmissionError::StaleAttempt | InboundAdmissionError::NotSteerable
        )
    {
        return ViewError::SteerUnavailable;
    }
    input_admission_error(error)
}

fn input_admission_error(error: InboundAdmissionError) -> ViewError {
    match error {
        error @ InboundAdmissionError::ModelUnavailable { .. } => {
            ViewError::InvalidModelConfiguration {
                message: error.to_string(),
            }
        }
        InboundAdmissionError::Mailbox(crate::runtime::inbound::MailboxError::Durable(
            rustx_session::StoreError::Storage(_),
        )) => ViewError::OutcomeUnknown,
        error => ViewError::InvalidState {
            message: error.to_string(),
        },
    }
}

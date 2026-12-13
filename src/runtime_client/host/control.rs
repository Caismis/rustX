//! Attachment admission and the control surface forwarded to native owners.
//! Detach is never cancellation; read-only attachments never control.
use super::super::projection::views::background_view;
use super::{
    Arc, AttachmentId, AttachmentState, CancelAttemptError, ClientInner, InboundAdmissionError,
    InteractionRef, InteractionResponse, ManualCompactionError, ModelUpdateError,
    RUNTIME_CLIENT_PROTOCOL_VERSION, RoutedInteractionError, RuntimeClientError,
    RuntimeClientResult, SessionModelConfig, ToolExecutionId,
};

type JobTail =
    futures_util::future::BoxFuture<'static, Result<RuntimeClientResult, RuntimeClientError>>;

fn job_control_error(
    id: &ToolExecutionId,
    error: crate::tools::background::JobControlError,
) -> RuntimeClientError {
    use crate::tools::background::JobControlError;
    match error {
        JobControlError::UnknownJob => RuntimeClientError::UnknownBackgroundExecution {
            execution_id: id.clone(),
        },
        JobControlError::PublicationAbandoned => {
            RuntimeClientError::JobPublicationAbandoned { job_id: id.clone() }
        }
        JobControlError::SettlementUnconfirmed(message) => {
            RuntimeClientError::JobSettlementUnconfirmed {
                job_id: id.clone(),
                message,
            }
        }
        JobControlError::Unavailable(message) => {
            RuntimeClientError::ObservationUnavailable { message }
        }
    }
}

/// Shared parameter authority, checked before resolving child ownership or storage.
pub(super) fn agent_control_error(
    id: &crate::runtime::identity::AgentId,
    error: crate::runtime::subagent::AgentControlError,
) -> RuntimeClientError {
    match error {
        crate::runtime::subagent::AgentControlError::NotDelivered => {
            RuntimeClientError::AgentNotDelivered {
                agent_id: id.clone(),
            }
        }
        crate::runtime::subagent::AgentControlError::DeliveryUnknown => {
            RuntimeClientError::AgentDeliveryUnknown {
                agent_id: id.clone(),
            }
        }
        crate::runtime::subagent::AgentControlError::Stopping => {
            RuntimeClientError::AgentStopping {
                agent_id: id.clone(),
            }
        }
        crate::runtime::subagent::AgentControlError::Unknown(agent_id) => {
            RuntimeClientError::UnknownAgent { agent_id }
        }
        crate::runtime::subagent::AgentControlError::Settlement => {
            RuntimeClientError::AgentSettlement {
                agent_id: id.clone(),
            }
        }
        error => RuntimeClientError::InvalidState {
            message: error.to_string(),
        },
    }
}

impl ClientInner {
    pub(crate) fn lifecycle(&self) -> Option<crate::runtime::types::ConversationLifecycle> {
        self.runtime
            .as_ref()
            .map(crate::runtime::conversation_runtime::ConversationRuntime::lifecycle)
    }

    pub(crate) fn with_pending_interaction_header<T>(
        &self,
        interaction: &InteractionRef,
        publish: impl FnOnce(&crate::observation::interaction::RuntimeClientInteractionHeader) -> T,
    ) -> Option<T> {
        self.runtime
            .as_ref()?
            .with_pending_interaction_header(interaction, publish)
    }

    pub(crate) fn pending_interaction_headers(
        &self,
    ) -> Vec<crate::observation::interaction::RuntimeClientInteractionHeader> {
        self.runtime.as_ref().map_or_else(
            Vec::new,
            crate::runtime::conversation_runtime::ConversationRuntime::pending_interaction_headers,
        )
    }
    pub(crate) async fn vet_turn(
        &self,
        content: &[crate::message::types::UserContentBlock],
        expected: Option<&crate::runtime::identity::AttemptId>,
        id: &str,
        queued: bool,
    ) -> Result<Option<crate::durable::hooks::HookSubmission>, RuntimeClientError> {
        self.ensure_writable_runtime()?;
        self.runtime
            .as_ref()
            .expect("writable runtime")
            .vet_turn_input(id, content, expected, queued)
            .await
            .map_err(|error| admit_turn_error(error, expected.is_some()))
    }
    pub(crate) fn discard_vetted_input(
        &self,
        vetted: Option<&crate::durable::hooks::HookSubmission>,
    ) -> Result<(), RuntimeClientError> {
        if let Some(vetted) = vetted {
            self.runtime
                .as_ref()
                .expect("writable runtime")
                .store()
                .displace_submission(
                    &vetted.correlation,
                    rustx_types::hooks::HookDisposition::DisplacedByRevision,
                )
                .map_err(|e| RuntimeClientError::InvalidState {
                    message: e.to_string(),
                })?;
        }
        Ok(())
    }
    pub(crate) fn hook_input_lookup(
        &self,
        id: &str,
    ) -> Result<Option<crate::durable::hooks::HookSubmissionStatus>, RuntimeClientError> {
        self.runtime
            .as_ref()
            .ok_or(RuntimeClientError::NotAttached)?
            .store()
            .hook_submission_status(&format!("app-server:{id}"))
            .map_err(|e| RuntimeClientError::InvalidState {
                message: e.to_string(),
            })
    }
    pub(crate) fn admit_turn(
        &self,
        content: Vec<crate::message::types::UserContentBlock>,
        expected: Option<&crate::runtime::identity::AttemptId>,
        input_id: &str,
        vetted: Option<&crate::durable::hooks::HookSubmission>,
    ) -> Result<crate::runtime::conversation_runtime::TurnInputAdmission, RuntimeClientError> {
        self.ensure_writable_runtime()?;
        self.runtime
            .as_ref()
            .expect("writable runtime")
            .start_or_steer_vetted(content, expected, input_id, vetted)
            .map_err(|error| admit_turn_error(error, expected.is_some()))
    }

    pub(crate) fn lookup_input(
        &self,
        input_id: &str,
    ) -> Result<Option<crate::durable::inbox::InboundAcceptance>, RuntimeClientError> {
        self.runtime
            .as_ref()
            .ok_or_else(|| RuntimeClientError::InvalidState {
                message: "Thread runtime is not live".into(),
            })?
            .lookup_input(input_id)
            .map_err(|e| RuntimeClientError::InvalidState {
                message: e.to_string(),
            })
    }
    pub(crate) fn queue_inbound(
        &self,
        content: Vec<crate::message::types::UserContentBlock>,
        input_id: &str,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        self.ensure_writable_runtime()?;
        let accepted = self
            .runtime
            .as_ref()
            .expect("writable runtime")
            .queue_inbound(content, input_id)
            .map_err(input_admission_error)?;
        Ok(RuntimeClientResult::InboundAccepted {
            message_id: accepted.message_id,
            inbound_sequence: accepted.inbound_sequence,
        })
    }

    pub(crate) fn interrupt_turn(
        &self,
        expected: &crate::runtime::identity::AttemptId,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        self.ensure_writable_runtime()?;
        self.runtime
            .as_ref()
            .expect("writable runtime")
            .cancel_current_attempt(expected)
            .map(|attempt_id| RuntimeClientResult::AttemptCancellationAccepted { attempt_id })
            .map_err(|error| match error {
                CancelAttemptError::NoCurrentAttempt => RuntimeClientError::NoCurrentAttempt,
                CancelAttemptError::GoalPauseFailed { diagnostic } => {
                    RuntimeClientError::InvalidState {
                        message: diagnostic,
                    }
                }
            })
    }
    pub(crate) fn workspace_changes(&self) -> Option<Arc<crate::workspace_changes::ChangesStore>> {
        self.runtime
            .as_ref()
            .map(|runtime| Arc::clone(&runtime.tool_runtime().workspace_changes))
    }
    /// Admits one attachment: the internal primitive behind the
    /// `initialize` protocol method.
    ///
    /// Each attachment has an independent close gate and subscription. The
    /// native Conversation remains the only execution writer.
    ///
    /// # Errors
    /// Rejects unsupported versions and exhausted identity sequences.
    pub(crate) fn attach(
        self: &Arc<Self>,
        protocol_version: u16,
    ) -> Result<
        (
            super::super::attachment::RuntimeAttachment,
            RuntimeClientResult,
        ),
        RuntimeClientError,
    > {
        self.attach_with_mode(protocol_version, false)
    }

    /// Admits one explicitly read-only attachment. Read-only attachments may
    /// coexist with writable attachments and with one another; they
    /// consume only projection subscription state and never change provider
    /// admission or runtime lifecycle state.
    pub(crate) fn attach_read_only(
        self: &Arc<Self>,
        protocol_version: u16,
    ) -> Result<
        (
            super::super::attachment::RuntimeAttachment,
            RuntimeClientResult,
        ),
        RuntimeClientError,
    > {
        self.attach_with_mode(protocol_version, true)
    }

    pub(super) fn attach_with_mode(
        self: &Arc<Self>,
        protocol_version: u16,
        read_only_attachment: bool,
    ) -> Result<
        (
            super::super::attachment::RuntimeAttachment,
            RuntimeClientResult,
        ),
        RuntimeClientError,
    > {
        if protocol_version != RUNTIME_CLIENT_PROTOCOL_VERSION {
            return Err(RuntimeClientError::UnsupportedProtocolVersion {
                supported: RUNTIME_CLIENT_PROTOCOL_VERSION,
                requested: protocol_version,
            });
        }
        let attachment = self.admit_attachment_identity(read_only_attachment)?;
        let result = RuntimeClientResult::Initialized {
            attachment_id: attachment.attachment_id().clone(),
            conversation_id: self.conversation_id.clone(),
            agent_id: self.agent_id.clone(),
            activation_id: self
                .state
                .lock()
                .expect("native attachment scope")
                .projection
                .activation_id()
                .cloned(),
            protocol_version: RUNTIME_CLIENT_PROTOCOL_VERSION,
            read_only: self.read_only || read_only_attachment,
            capabilities: vec!["checkpoint".into(), "events".into(), "content_read".into()],
        };
        Ok((attachment, result))
    }

    /// Identity admission does no Store reads and materializes no display state.
    /// The Projection lock is the sole admission linearization point. Checkpoints
    /// and subscriptions are independent reads after this finite receipt.
    pub(crate) fn admit_attachment_identity(
        self: &Arc<Self>,
        read_only_attachment: bool,
    ) -> Result<super::super::attachment::RuntimeAttachment, RuntimeClientError> {
        self.ensure_worker();
        let read_only_attachment = self.read_only || read_only_attachment;
        let mut state = self.state.lock().expect("native projection lock");
        let sequence = state
            .next_attachment_seq
            .checked_add(1)
            .ok_or(RuntimeClientError::ProjectionExhausted)?;
        let attachment_id = AttachmentId::new(format!("attachment-{sequence}"));
        let authority = Arc::new(super::Mutex::new(true));
        let admission = AttachmentState {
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

    /// Releases one attachment. Idempotent: a second detach (or an
    /// attachment drop after an explicit detach) is a no-op. Detach is
    /// never cancellation and never shutdown.
    ///
    /// # Panics
    ///
    /// Panics only if the host lock is poisoned, which would mean a
    /// previous operation panicked while holding the lock.
    pub(crate) fn detach(&self, attachment_id: &AttachmentId) {
        // Capture the registered gate without holding Projection while waiting
        // for an admitted mutation. Transfer/cancel may publish into Projection.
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

    /// Submits one inbound user message through the conversation runtime's
    /// single publish path.
    ///
    /// The runtime owns authoritative metadata: the message identity, the
    /// inbound sequence, the persisted timestamp, and the provenance are
    /// all runtime-assigned. Success means accepted/published, never
    /// assistant-finished: the runtime wake gate admits the next attempt
    /// when the runtime is idle, and while an attempt is running the
    /// message waits in the authoritative mailbox for the next safe-boundary
    /// drain. The host never admits an attempt itself.
    ///
    /// # Errors
    ///
    /// Returns [`RuntimeClientError::InvalidRequest`] for empty content,
    /// [`RuntimeClientError::RuntimeShutdown`] after shutdown, and
    /// [`RuntimeClientError::InvalidState`] for a mailbox admission
    /// failure.
    pub(crate) async fn submit_inbound(
        &self,
        content: Vec<crate::message::types::UserContentBlock>,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        if content
            .iter()
            .any(|b| !matches!(b, crate::message::types::UserContentBlock::Text(_)))
        {
            return Err(RuntimeClientError::InvalidRequest {
                message: "user uploads require server-issued Session receipts".into(),
            });
        }
        self.submit_session_inbound(content).await
    }

    pub(crate) async fn vet_edit(
        &self,
        expected: &crate::durable::PendingInboundRef,
        text: &str,
        correlation: String,
    ) -> Result<Option<crate::durable::hooks::HookSubmission>, RuntimeClientError> {
        self.ensure_writable_runtime()?;
        self.runtime
            .as_ref()
            .expect("writable runtime")
            .vet_pending_edit(expected, text, correlation)
            .await
            .map_err(input_admission_error)
    }

    pub(crate) fn edit_pending(
        &self,
        expected: &crate::durable::PendingInboundRef,
        text: &str,
        correlation: &str,
    ) -> Result<crate::durable::PendingMutationOutcome, RuntimeClientError> {
        self.ensure_writable_runtime()?;
        Ok(self
            .runtime
            .as_ref()
            .expect("writable runtime")
            .tool_runtime()
            .mailbox()
            .edit_pending(expected, text, Some(correlation))
            .unwrap_or(crate::durable::PendingMutationOutcome::DurabilityUncertain))
    }

    pub(crate) fn remove_pending(
        &self,
        expected: &crate::durable::PendingInboundRef,
    ) -> Result<crate::durable::PendingMutationOutcome, RuntimeClientError> {
        self.ensure_writable_runtime()?;
        let runtime = self.runtime.as_ref().expect("writable runtime");
        Ok(runtime
            .tool_runtime()
            .mailbox()
            .remove_pending(expected)
            .unwrap_or(crate::durable::PendingMutationOutcome::DurabilityUncertain))
    }

    pub(crate) fn steer_queued(
        &self,
        expected: &crate::runtime::identity::AttemptId,
        scope: &crate::durable::PendingSteerScope,
    ) -> Result<crate::durable::PendingMutationOutcome, RuntimeClientError> {
        self.ensure_writable_runtime()?;
        match self
            .runtime
            .as_ref()
            .expect("writable runtime")
            .steer_queued(expected, scope)
        {
            Ok(outcome) => Ok(outcome),
            Err(InboundAdmissionError::Mailbox(_)) => {
                Ok(crate::durable::PendingMutationOutcome::DurabilityUncertain)
            }
            Err(error) => Err(input_admission_error(error)),
        }
    }

    pub(crate) async fn submit_session_inbound(
        &self,
        content: Vec<crate::message::types::UserContentBlock>,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        self.ensure_writable_runtime()?;
        let runtime = self
            .runtime
            .as_ref()
            .expect("a writable Runtime Client host has a runtime");
        let admission = runtime
            .submit_inbound(content)
            .await
            .map_err(|error| match error {
                InboundAdmissionError::Shutdown => RuntimeClientError::RuntimeShutdown,
                InboundAdmissionError::Inactive => RuntimeClientError::InvalidState {
                    message: "the conversation runtime is not activated".to_owned(),
                },
                InboundAdmissionError::EmptyContent => RuntimeClientError::InvalidRequest {
                    message: "inbound content must not be empty".to_owned(),
                },
                InboundAdmissionError::DurabilityFailed { message } => {
                    RuntimeClientError::InvalidState { message }
                }
                InboundAdmissionError::Mailbox(error) => RuntimeClientError::InvalidState {
                    message: error.to_string(),
                },
                error @ InboundAdmissionError::ModelUnavailable { .. } => {
                    RuntimeClientError::InvalidModelConfiguration {
                        message: error.to_string(),
                    }
                }
                // The activation guidance seal belongs to the child plane;
                // the human submit path never enters that class.
                error @ (InboundAdmissionError::HookGate { .. }
                | InboundAdmissionError::GuidanceSealed
                | InboundAdmissionError::StaleAttempt
                | InboundAdmissionError::NotSteerable
                | InboundAdmissionError::InvalidInputId) => RuntimeClientError::InvalidState {
                    message: error.to_string(),
                },
            })?;
        Ok(RuntimeClientResult::InboundAccepted {
            message_id: admission.message_id,
            inbound_sequence: admission.inbound_sequence,
        })
    }

    /// Requests cancellation through the native current-attempt owner.
    ///
    /// Selection and cancellation share the coordinator's admission/settlement
    /// lock. Observation availability and publication progress do not select
    /// the target or gate this control. The returned native identity denotes
    /// acceptance, while terminal settlement remains owned by the Agent Loop.
    ///
    /// # Errors
    /// Returns the native no-current-attempt or Goal-pause failure.
    pub(crate) fn cancel_current_attempt(&self) -> Result<RuntimeClientResult, RuntimeClientError> {
        self.ensure_writable_runtime()?;
        let result = self
            .runtime
            .as_ref()
            .expect("a writable Runtime Client host has a runtime")
            .cancel_active_attempt();
        #[cfg(test)]
        if let Some(hook) = self.cancellation_receipt_hook.lock().unwrap().take() {
            hook();
        }
        match result {
            Ok(attempt_id) => Ok(RuntimeClientResult::AttemptCancellationAccepted { attempt_id }),
            Err(CancelAttemptError::NoCurrentAttempt) => Err(RuntimeClientError::NoCurrentAttempt),
            // The attempt was cancelled, but the interrupt's durable Goal
            // pause did not commit (Issue #351). The client is told the
            // truth rather than shown a pause that does not exist.
            Err(CancelAttemptError::GoalPauseFailed { diagnostic }) => {
                Err(RuntimeClientError::InvalidState {
                    message: format!(
                        "the attempt was cancelled, but the Goal could not be durably paused: {diagnostic}"
                    ),
                })
            }
        }
    }

    /// Runs one manual idle context compaction to its terminal result and
    /// returns the exact native commit receipt for this invocation.
    pub(crate) async fn compact_context(
        &self,
        request_id: Option<crate::runtime::identity::ManualCompactionRequestId>,
        instructions: Option<String>,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        self.ensure_writable_runtime()?;
        let handle = self
            .runtime
            .as_ref()
            .expect("a writable Runtime Client host has a runtime")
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
        futures_util::future::BoxFuture<'static, Result<RuntimeClientResult, RuntimeClientError>>,
        RuntimeClientError,
    > {
        self.ensure_writable_runtime()?;
        let handle = self
            .runtime
            .as_ref()
            .expect("writable runtime")
            .admit_compaction(request_id, instructions)
            .map_err(Self::compaction_error)?;
        // The transferred reply must not retain the host's Runtime or Store
        // allocation after native retirement. Only the exact receipt travels.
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
        tokio::sync::oneshot::Receiver<
            crate::runtime::conversation_runtime::ManualCompactionOutcome,
        >,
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

    fn compaction_error(error: ManualCompactionError) -> RuntimeClientError {
        match error {
            ManualCompactionError::Inactive | ManualCompactionError::Busy => {
                RuntimeClientError::InvalidState {
                    message: error.to_string(),
                }
            }
            ManualCompactionError::InvalidInstructions => RuntimeClientError::InvalidRequest {
                message: error.to_string(),
            },
            ManualCompactionError::Shutdown => RuntimeClientError::RuntimeShutdown,
            ManualCompactionError::ModelUnavailable { .. } => {
                RuntimeClientError::InvalidModelConfiguration {
                    message: error.to_string(),
                }
            }
            ManualCompactionError::DurabilityFailed { message }
            | ManualCompactionError::Durable { message } => {
                RuntimeClientError::InvalidState { message }
            }
            ManualCompactionError::Context(context)
                if matches!(
                    context.kind,
                    crate::context::ContextErrorKind::NoProgress
                        | crate::context::ContextErrorKind::CannotFit
                        | crate::context::ContextErrorKind::AuxiliaryBusy
                        | crate::context::ContextErrorKind::AuxiliaryLifecycleBusy
                ) =>
            {
                RuntimeClientError::InvalidState {
                    message: context.message,
                }
            }
            ManualCompactionError::Context(context) => RuntimeClientError::RuntimeFailure {
                message: context.message,
            },
        }
    }

    async fn finish_compaction(
        handle: crate::runtime::conversation_runtime::ManualCompactionHandle,
        #[cfg(test)] gate: Option<super::ManualCompactionResponseGate>,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        let outcome = handle.wait().await.map_err(Self::compaction_error)?;
        #[cfg(test)]
        if let Some((committed, release)) = gate {
            let _ = committed.send(outcome.clone());
            let _ = release.await;
        }
        Ok(match outcome {
            crate::runtime::conversation_runtime::ManualCompactionOutcome::Compacted {
                operation_id,
                generation,
                checkpoint_id,
                activation_id,
                tokens_before,
                estimated_tokens_after,
            } => RuntimeClientResult::ContextCompacted {
                compaction: Some(crate::observation::head::RuntimeClientCompactionView {
                    operation_id,
                    generation,
                    checkpoint_id,
                    activation_id,
                    tokens_before,
                    estimated_tokens_after,
                }),
            },
            crate::runtime::conversation_runtime::ManualCompactionOutcome::Skipped => {
                RuntimeClientResult::ContextCompactionSkipped
            }
        })
    }

    /// Accepts one typed native interaction response through the
    /// conversation-owned coordinator.
    ///
    /// # Errors
    ///
    /// Returns a typed Runtime Client error when the interaction is stale,
    /// already settled, or the response fails bounded validation.
    pub(crate) async fn respond_interaction(
        &self,
        interaction: &InteractionRef,
        response: InteractionResponse,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        self.ensure_writable_runtime()?;
        self.runtime
            .as_ref()
            .expect("a writable Runtime Client host has a runtime")
            .respond_interaction(interaction, response)
            .await
            .map(|()| RuntimeClientResult::InteractionResponseAccepted {
                interaction: interaction.clone(),
            })
            .map_err(|error| match error {
                RoutedInteractionError::NotPending { interaction } => {
                    RuntimeClientError::InteractionNotPending { interaction }
                }
                RoutedInteractionError::InvalidResponse { message } => {
                    RuntimeClientError::InteractionInvalidResponse { message }
                }
                RoutedInteractionError::AuditFailed { interaction } => {
                    RuntimeClientError::InteractionAuditFailed { interaction }
                }
            })
    }

    pub(crate) async fn cancel_interaction(
        &self,
        interaction: &InteractionRef,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        self.ensure_writable_runtime()?;
        self.runtime
            .as_ref()
            .expect("writable runtime")
            .control_interaction(
                interaction,
                crate::runtime::interaction::InteractionControl::Cancel,
            )
            .await
            .map(|()| RuntimeClientResult::InteractionResponseAccepted {
                interaction: interaction.clone(),
            })
            .map_err(|error| match error {
                RoutedInteractionError::NotPending { interaction } => {
                    RuntimeClientError::InteractionNotPending { interaction }
                }
                RoutedInteractionError::InvalidResponse { message } => {
                    RuntimeClientError::InteractionInvalidResponse { message }
                }
                RoutedInteractionError::AuditFailed { interaction } => {
                    RuntimeClientError::InteractionAuditFailed { interaction }
                }
            })
    }

    pub(crate) fn goal_control(
        &self,
        control: crate::goal::GoalControl,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        if matches!(control, crate::goal::GoalControl::Show) {
            return self.domain_page("goal", 0, 32);
        }
        let runtime = self
            .runtime
            .as_ref()
            .ok_or_else(|| RuntimeClientError::InvalidState {
                message: "No live Goal capability in historical inspection".to_owned(),
            })?;
        runtime
            .control_goal(control)
            .map(|view| RuntimeClientResult::GoalMutation {
                reference: view.current.map(|goal| goal.reference),
            })
            .map_err(|message| RuntimeClientError::InvalidRequest { message })
    }

    /// Reads the authoritative session model state through the folded
    /// projection, so the value always agrees with the snapshot read model.
    ///
    /// # Errors
    ///
    /// Returns [`RuntimeClientError::ProjectionExhausted`] when the
    /// observation stream is over.
    pub(crate) fn model_get(&self) -> Result<RuntimeClientResult, RuntimeClientError> {
        self.domain_page("model", 0, 32)
    }

    /// Replaces a standalone conversation's in-memory model configuration.
    /// Durable Session runtimes reject this control; their native Session owner
    /// must commit settings, retained binding, and runtime authority together.
    ///
    /// # Linearization
    ///
    /// The runtime resolves from an immutable capture off the coordinator
    /// lock, then fences and commits under the lock that also owns admission. An
    /// update therefore either linearizes before an admission (and that
    /// attempt observes it) or after it (and only later attempts observe
    /// it). There is no third possibility and no timing assumption.
    ///
    /// # Transactionality
    ///
    /// A rejected update changes nothing: the session keeps its previous
    /// configuration, no cursor is allocated, and no event is published.
    ///
    /// # Errors
    ///
    /// Returns [`RuntimeClientError::InvalidModelConfiguration`] when the
    /// configuration cannot be resolved against the catalog or cannot run
    /// under the session context policy, [`RuntimeClientError::InvalidState`]
    /// for a durable Session or while the runtime is not yet activated, and
    /// [`RuntimeClientError::ProjectionExhausted`] when the observation
    /// stream is over.
    pub(crate) fn model_set(
        &self,
        config: SessionModelConfig,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        self.ensure_writable_runtime()?;
        let state = self.lock_state();
        state.projection.snapshot_ref_checked()?;
        drop(state);
        self.runtime
            .as_ref()
            .expect("a writable Runtime Client host has a runtime")
            .model_set(config)
            .map_err(|error| match error {
                ModelUpdateError::SessionOwned => RuntimeClientError::InvalidState {
                    message: "Session model selection requires the native Session owner".to_owned(),
                },
                ModelUpdateError::Conflict => RuntimeClientError::ModelSelectionConflict,
                ModelUpdateError::Inactive => RuntimeClientError::InvalidState {
                    message: "the conversation runtime is not activated".to_owned(),
                },
                ModelUpdateError::InvalidConfiguration(message) => {
                    RuntimeClientError::InvalidModelConfiguration { message }
                }
                ModelUpdateError::DurabilityFailed { message } => {
                    RuntimeClientError::InvalidState { message }
                }
            })?;
        Ok(RuntimeClientResult::ModelSet)
    }

    #[cfg(test)]
    pub(crate) fn job_status(
        &self,
        id: &ToolExecutionId,
    ) -> Result<super::super::snapshot::RuntimeClientJob, RuntimeClientError> {
        let snapshot = self
            .runtime
            .as_ref()
            .and_then(|r| r.background_status(id))
            .ok_or_else(|| RuntimeClientError::UnknownBackgroundExecution {
                execution_id: id.clone(),
            })?;
        Ok(background_view(&snapshot))
    }

    fn job_registry(
        &self,
    ) -> Result<&crate::tools::background::ConversationBackgroundRegistry, RuntimeClientError> {
        self.runtime
            .as_ref()
            .map(crate::runtime::conversation_runtime::ConversationRuntime::background_registry)
            .ok_or(RuntimeClientError::RuntimeShutdown)
    }

    pub(crate) fn supervised_jobs(
        &self,
        offset: usize,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        if offset as u64 > crate::observation::content::CONTENT_SAFE_INTEGER_MAX {
            return Err(RuntimeClientError::InvalidRequest {
                message: "Job offset exceeds the exact integer domain".into(),
            });
        }
        let list = self.job_registry()?.job_list().map_err(|error| {
            let message = match error {
                crate::tools::background::JobControlError::Unavailable(message) => message,
                _ => "Job supervision is unavailable".into(),
            };
            RuntimeClientError::ObservationUnavailable { message }
        })?;
        // Keep both transports within one frame. The offset addresses this read's
        // order, and no read mutates a Job or advances an owner-side cursor.
        let mut remaining = crate::observation::bounded::CHECKPOINT_TARGET_BYTES;
        let mut jobs = Vec::new();
        let mut next_offset = None;
        for (index, job) in list.jobs.into_iter().enumerate().skip(offset) {
            let Some(bytes) =
                crate::observation::bounded::bounded_len(&job, remaining.saturating_sub(1))
            else {
                if jobs.is_empty() {
                    return Err(RuntimeClientError::ObservationCapacityExceeded);
                }
                next_offset = Some(index);
                break;
            };
            remaining -= bytes + 1;
            jobs.push(job);
        }
        Ok(RuntimeClientResult::SupervisedJobs { jobs, next_offset })
    }

    pub(crate) fn admit_job_output(
        &self,
        id: &ToolExecutionId,
        wait: bool,
        timeout_ms: Option<u64>,
    ) -> Result<JobTail, RuntimeClientError> {
        let deadline = std::num::NonZeroU64::new(timeout_ms.unwrap_or(30_000))
            .and_then(|ms| {
                tokio::time::Instant::now().checked_add(std::time::Duration::from_millis(ms.get()))
            })
            .ok_or_else(|| RuntimeClientError::InvalidRequest {
                message: "Job timeout_ms must be positive and fit the clock range".into(),
            })?;
        let registry = self.job_registry()?.clone();
        let id = id.clone();
        Ok(Box::pin(async move {
            let result = registry
                .job_output(&id, wait.then_some(deadline))
                .await
                .map_err(|error| job_control_error(&id, error))?;
            Ok(RuntimeClientResult::JobOutput {
                result: Box::new(result),
            })
        }))
    }

    pub(crate) fn admit_job_kill(
        &self,
        id: &ToolExecutionId,
        reason: Option<String>,
    ) -> Result<JobTail, RuntimeClientError> {
        self.ensure_writable_runtime()?;
        let registry = self.job_registry()?.clone();
        let id = id.clone();
        Ok(Box::pin(async move {
            let result = registry
                .job_kill(&id, reason.as_deref())
                .await
                .map_err(|error| job_control_error(&id, error))?;
            Ok(RuntimeClientResult::JobKill {
                result: Box::new(result),
            })
        }))
    }

    pub(crate) fn job_status_page(
        &self,
        id: &ToolExecutionId,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        if !self
            .runtime
            .as_ref()
            .is_some_and(|runtime| runtime.background_registry().contains_execution(id))
        {
            return Err(RuntimeClientError::UnknownBackgroundExecution {
                execution_id: id.clone(),
            });
        }
        self.domain_page(&format!("jobs.{id}"), 0, 32)
    }

    pub(crate) fn job_list(
        &self,
        active_only: bool,
        cursor: Option<&str>,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        let listing = self
            .runtime
            .as_ref()
            .ok_or(RuntimeClientError::RuntimeShutdown)?
            .background_registry()
            .listing_page(active_only, cursor)
            .map_err(|message| RuntimeClientError::InvalidRequest {
                message: message.into(),
            })?;
        Ok(RuntimeClientResult::JobPage {
            page: super::super::snapshot::RuntimeClientJobPage {
                jobs: listing.snapshots.iter().map(background_view).collect(),
                returned: listing.returned,
                matched: listing.matched as u64,
                limit: listing.limit,
                truncated: listing.truncated,
                next_cursor: listing.next_cursor,
            },
        })
    }

    pub(crate) fn job_cancel_intent(
        &self,
        id: &ToolExecutionId,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        self.ensure_writable_runtime()?;
        let runtime = self
            .runtime
            .as_ref()
            .ok_or(RuntimeClientError::RuntimeShutdown)?;
        let job_id = runtime
            .background_cancel_intent(id)
            .map_err(|_| RuntimeClientError::RuntimeShutdown)?
            .ok_or_else(|| RuntimeClientError::UnknownBackgroundExecution {
                execution_id: id.clone(),
            })?;
        Ok(RuntimeClientResult::JobCancellationAccepted { job_id })
    }

    pub(crate) fn admit_job_wait(
        &self,
        id: &ToolExecutionId,
    ) -> Result<
        futures_util::future::BoxFuture<'static, Result<RuntimeClientResult, RuntimeClientError>>,
        RuntimeClientError,
    > {
        let background = self
            .runtime
            .as_ref()
            .ok_or_else(|| RuntimeClientError::UnknownBackgroundExecution {
                execution_id: id.clone(),
            })?
            .background_registry();
        if !background.contains_execution(id) {
            return Err(RuntimeClientError::UnknownBackgroundExecution {
                execution_id: id.clone(),
            });
        }
        let wait = background.wait_until_terminal(id);
        let id = id.clone();
        Ok(Box::pin(async move {
            let snapshot = wait.await.map_err(|error| match error {
                crate::tools::background::BackgroundWaitError::UnknownJob => {
                    RuntimeClientError::UnknownBackgroundExecution {
                        execution_id: id.clone(),
                    }
                }
                crate::tools::background::BackgroundWaitError::PublicationAbandoned => {
                    RuntimeClientError::JobPublicationAbandoned { job_id: id.clone() }
                }
            })?;
            Ok(RuntimeClientResult::JobOutcome {
                job_id: snapshot.execution_id.clone(),
                state: snapshot.state,
            })
        }))
    }

    pub(crate) async fn job_wait(
        &self,
        id: &ToolExecutionId,
    ) -> Result<RuntimeClientResult, RuntimeClientError> {
        self.admit_job_wait(id)?.await
    }

    /// Fences every semantic mutation from a durable inspection host. The
    /// read-only host owns no coordinator, mailbox, registry, or lifecycle
    /// handle, so an inspection client cannot accidentally become an
    /// execution owner through a control request.
    pub(super) fn ensure_writable_runtime(&self) -> Result<(), RuntimeClientError> {
        if self.read_only {
            return Err(RuntimeClientError::InvalidState {
                message: "conversation inspection is read-only".to_owned(),
            });
        }
        if self.runtime.is_none() {
            return Err(RuntimeClientError::InvalidState {
                message: "the conversation runtime is unavailable".to_owned(),
            });
        }
        Ok(())
    }

    /// Read the native capability projection.
    pub(crate) fn capability(&self) -> Result<RuntimeClientResult, RuntimeClientError> {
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
    /// Returns [`RuntimeClientError::ProjectionExhausted`] when the
    /// observation stream is over.
    pub(crate) fn model_catalog(&self) -> Result<RuntimeClientResult, RuntimeClientError> {
        self.domain_page("model_catalog.models", 0, 32)
    }
}

fn admit_turn_error(error: InboundAdmissionError, steering: bool) -> RuntimeClientError {
    if steering
        && matches!(
            error,
            InboundAdmissionError::StaleAttempt | InboundAdmissionError::NotSteerable
        )
    {
        return RuntimeClientError::SteerUnavailable;
    }
    input_admission_error(error)
}

fn input_admission_error(error: InboundAdmissionError) -> RuntimeClientError {
    match error {
        error @ InboundAdmissionError::ModelUnavailable { .. } => {
            RuntimeClientError::InvalidModelConfiguration {
                message: error.to_string(),
            }
        }
        InboundAdmissionError::Mailbox(crate::runtime::inbound::MailboxError::Durable(
            crate::durable::ConversationStoreError::Storage(_),
        )) => RuntimeClientError::OutcomeUnknown,
        error => RuntimeClientError::InvalidState {
            message: error.to_string(),
        },
    }
}
